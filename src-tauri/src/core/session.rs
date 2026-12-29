//! Connecting, disconnecting and transmitting.
//!
//! Three rules keep a message from being sent by accident:
//!
//! 1. The offline gate (`AppState::gate`). Connecting, sending and starting a
//!    job hold it for reading; going offline holds it for writing, so nothing
//!    can start until the `OfflineGuard` is dropped. A slow connect can keep
//!    the gate for a while, so going offline first counts itself in
//!    `AppState::offline_requests`. From then on every new start is refused,
//!    including one that is past the gate but not yet running.
//! 2. The net guard (`AppState::net_guards`). Connecting, closing and starting
//!    a job on one net happen one at a time. Without it, a job could check the
//!    connection while the net is closing, then register after the clean-up
//!    has passed and be left behind. Always take the gate before a net guard.
//!    The receive, stats and cyclic loops never take a net guard, because
//!    closing a net waits for them while holding it.
//! 3. The connection number (`Channel::connection`). Every loop belongs to the
//!    connection it was started on and stops when that number changes, so
//!    nothing resumes on a later connection.

use super::batcher::FrameBatcher;
use super::bus_stats::BusStats;
use super::channel::{Channel, ChannelConfig, ChannelManager};
use super::message::{CanFrame, FramePayload};
use crate::hal::traits::BusState;
use crate::{AppState, PeriodicJob};
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{watch, OwnedRwLockReadGuard, OwnedRwLockWriteGuard};
use tokio::task::JoinHandle;

/// Sends a named event to the frontend.
pub type EventEmitter = Arc<dyn Fn(&str, serde_json::Value) + Send + Sync>;

/// Maximum frames drained from a channel per receive-pump tick.
const RX_BATCH_SIZE: usize = 2048;

/// A cyclic message that can't be sent is reported at most this often.
const FAILURE_REPORT_INTERVAL: Duration = Duration::from_secs(10);

const NOT_CONNECTED: &str = "Net is not connected";
const GOING_OFFLINE: &str = "bootCAN is going offline";

/// Bus statistics with channel ID for per-channel tracking
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChannelBusStats {
    pub channel_id: String,
    pub bus_state: BusState,
    #[serde(flatten)]
    pub stats: BusStats,
}

/// Nothing can connect or transmit until this is dropped.
#[must_use = "dropping the guard allows connecting and sending again"]
pub struct OfflineGuard {
    _gate: OwnedRwLockWriteGuard<()>,
    _request: OfflineRequest,
}

/// Counted in `AppState::offline_requests` until dropped.
struct OfflineRequest(Arc<AtomicUsize>);

impl OfflineRequest {
    fn new(state: &AppState) -> Self {
        state.offline_requests.fetch_add(1, Ordering::SeqCst);
        Self(state.offline_requests.clone())
    }
}

impl Drop for OfflineRequest {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Fails once going offline has been requested, even while it still waits for
/// others. Anything that waits after entering the gate must check again.
fn refuse_when_going_offline(state: &AppState) -> Result<(), String> {
    if state.offline_requests.load(Ordering::SeqCst) > 0 {
        return Err(GOING_OFFLINE.to_string());
    }
    Ok(())
}

fn enter_gate(state: &AppState) -> Result<OwnedRwLockReadGuard<()>, String> {
    refuse_when_going_offline(state)?;
    state
        .gate
        .clone()
        .try_read_owned()
        .map_err(|_| GOING_OFFLINE.to_string())
}

fn net_guard(state: &AppState, channel_id: &str) -> Arc<tokio::sync::Mutex<()>> {
    state
        .net_guards
        .lock()
        .entry(channel_id.to_string())
        .or_default()
        .clone()
}

/// The net a frame names and its existing channel. There is no fallback: a
/// frame without a net is never sent.
fn channel_for<'a>(
    state: &AppState,
    frame: &'a FramePayload,
) -> Result<(&'a str, Arc<RwLock<Channel>>), String> {
    let channel_id = frame
        .channel
        .as_deref()
        .ok_or("Choose a net for this message")?;
    let channel = state
        .channel_manager
        .read()
        .get_channel(channel_id)
        .ok_or(NOT_CONNECTED)?;
    Ok((channel_id, channel))
}

/// Connect a net and start its receive and statistics loops.
pub async fn connect(
    state: &AppState,
    emit: EventEmitter,
    channel_id: &str,
    interface_id: &str,
    bitrate: u32,
) -> Result<(), String> {
    let _gate = enter_gate(state)?;
    let guard = net_guard(state, channel_id);
    let _net = guard.lock().await;

    let channel = state
        .channel_manager
        .write()
        .get_or_create_channel(channel_id);
    if channel.read().connection().is_some() {
        return Err("Net is already connected".to_string());
    }
    // A lost device may still be waiting for its clean-up.
    if let Err(e) = close_net(state, &emit, channel_id).await {
        log::warn!("Channel {} did not close cleanly: {}", channel_id, e);
    }
    state.channel_manager.write().set_active_channel(channel_id);

    let config = ChannelConfig {
        interface_id: interface_id.to_string(),
        bitrate,
        listen_only: false,
    };
    // Driver initialization can block for tens of milliseconds.
    let connection = {
        let (state, channel) = (state.clone(), channel.clone());
        tokio::task::spawn_blocking(move || {
            let mut channel = channel.write();
            // This may have waited for the net guard, the clean-up or the lock.
            refuse_when_going_offline(&state)?;
            channel.connect(config)
        })
        .await
        .map_err(|e| e.to_string())??
    };

    // Attach before the receive pump so a trace already running keeps this net.
    channel
        .write()
        .attach_recorder(state.trace_recorder.clone());
    if state.trace_recorder.is_recording() {
        let ts = channel.read().get_timestamp();
        state.trace_recorder.note_channel(channel_id, ts);
    }

    let tasks = vec![
        tokio::spawn(receive_loop(
            state.clone(),
            emit.clone(),
            channel_id.to_string(),
            channel.clone(),
            connection,
        )),
        tokio::spawn(stats_loop(
            emit,
            channel_id.to_string(),
            channel,
            connection,
            bitrate,
        )),
    ];
    state
        .channel_tasks
        .lock()
        .insert(channel_id.to_string(), tasks);

    log::info!(
        "Connected channel {} to {} at {} bps",
        channel_id,
        interface_id,
        bitrate
    );
    Ok(())
}

/// Disconnect a net after stopping its cyclic messages. Waits for a connect
/// in progress on this net, never on another. Unknown and offline nets are fine.
pub async fn disconnect(
    state: &AppState,
    emit: &EventEmitter,
    channel_id: &str,
) -> Result<(), String> {
    let guard = net_guard(state, channel_id);
    let _net = guard.lock().await;
    close_net(state, emit, channel_id).await?;
    log::info!("Disconnected channel {}", channel_id);
    Ok(())
}

/// Stop everything running on a net and leave it disconnected. The caller
/// must hold the net guard. Repeating it is harmless: jobs and tasks are
/// removed when first taken, so each job is reported once.
async fn close_net(state: &AppState, emit: &EventEmitter, channel_id: &str) -> Result<(), String> {
    end_jobs(state, emit, |job| job.channel_id == channel_id).await;

    let channel = state.channel_manager.read().get_channel(channel_id);
    let result = match channel {
        // Disconnecting joins the driver's reader thread; do it off-loop.
        Some(channel) => tokio::task::spawn_blocking(move || channel.write().disconnect())
            .await
            .unwrap_or_else(|e| Err(e.to_string())),
        None => Ok(()),
    };

    let tasks = state.channel_tasks.lock().remove(channel_id);
    for task in tasks.unwrap_or_default() {
        // Both loops only pause between ticks, so this skips their last sleep.
        task.abort();
        let _ = task.await;
    }
    result
}

/// Stop matching jobs, wait until they can send nothing more, and report them.
async fn end_jobs(state: &AppState, emit: &EventEmitter, matches: impl Fn(&PeriodicJob) -> bool) {
    let jobs = take_jobs(state, |_, job| matches(job));
    if jobs.is_empty() {
        return;
    }
    let mut job_ids = Vec::with_capacity(jobs.len());
    for (job_id, task) in jobs {
        let _ = task.await;
        job_ids.push(job_id);
    }
    emit(
        "periodic-jobs-ended",
        serde_json::json!({ "jobIds": job_ids }),
    );
}

/// Remove matching jobs and tell them to stop. The caller awaits the handles.
fn take_jobs(
    state: &AppState,
    matches: impl Fn(&str, &PeriodicJob) -> bool,
) -> Vec<(String, JoinHandle<()>)> {
    let mut jobs = state.periodic_jobs.write();
    let job_ids: Vec<String> = jobs
        .iter()
        .filter(|(id, job)| matches(id, job))
        .map(|(id, _)| id.clone())
        .collect();
    job_ids
        .into_iter()
        .filter_map(|id| {
            let job = jobs.remove(&id)?;
            let _ = job.cancel.send(true);
            Some((id, job.task))
        })
        .collect()
}

/// Stop every cyclic message, disconnect every net and stop playback.
/// Cyclic messages stop at once; only then does this wait for connects and
/// sends already in progress.
///
/// Emits `went-offline` when done, while nothing can start again yet: from then
/// on every net is disconnected and playback is stopped.
pub async fn go_offline(state: &AppState, emit: &EventEmitter) -> OfflineGuard {
    // Refuse new starts before stopping jobs, so none can slip in between.
    let request = OfflineRequest::new(state);
    end_jobs(state, emit, |_| true).await;

    let gate = state.gate.clone().write_owned().await;
    // Catch any start that was already under way. Do it before closing the
    // nets one by one, which can take a while.
    end_jobs(state, emit, |_| true).await;

    let channel_ids = state.channel_manager.read().get_channel_ids();
    for channel_id in channel_ids {
        if let Err(e) = disconnect(state, emit, &channel_id).await {
            log::error!("Channel {} did not close cleanly: {}", channel_id, e);
        }
    }

    state.trace_player.write().await.stop();
    let playback = state.playback_task.lock().take();
    if let Some(task) = playback {
        task.abort();
        let _ = task.await;
    }

    emit("went-offline", serde_json::Value::Null);
    OfflineGuard {
        _gate: gate,
        _request: request,
    }
}

/// Go offline, then forget every net, its symbols and frames not yet shown.
pub async fn reset(state: &AppState, emit: &EventEmitter) {
    let _offline = go_offline(state, emit).await;
    state.dbc_databases.write().clear();
    *state.channel_manager.write() = ChannelManager::new();
    state.frame_batcher.drain();
}

/// Send on the channel. Returns the frame as shown in the message list.
fn transmit(channel: &mut Channel, frame: CanFrame) -> Result<CanFrame, String> {
    // Get timestamp right before send
    let sent = frame
        .clone()
        .as_transmitted(&channel.id, channel.get_timestamp());
    channel.send(frame)?;
    Ok(sent)
}

/// Send one frame on the connected net it names.
pub async fn send_once(state: &AppState, frame: FramePayload) -> Result<(), String> {
    let _gate = enter_gate(state)?;
    let (_, channel) = channel_for(state, &frame)?;

    // Sending is non-blocking (queues into the driver), so no offloading needed.
    let sent = {
        let mut channel = channel.write();
        refuse_when_going_offline(state)?;
        if channel.connection().is_none() {
            return Err(NOT_CONNECTED.to_string());
        }
        transmit(&mut channel, frame.into())?
    };

    // Queue the sent frame for the frontend
    state.frame_batcher.push(sent);
    Ok(())
}

/// Start sending a frame every `interval_ms` on the connected net it names.
/// Returns the job id. The job ends with that net's current connection, and
/// whatever closes the connection reports it.
///
/// Emits `periodic-send-failed` when the driver doesn't accept the frame; see
/// `FailureReports`. The job goes on trying. The first event can come before
/// this returns the job id.
pub async fn start_job(
    state: &AppState,
    emit: &EventEmitter,
    frame: FramePayload,
    interval_ms: u64,
) -> Result<String, String> {
    let _gate = enter_gate(state)?;
    if interval_ms == 0 {
        return Err("Cycle time must be at least 1 ms".to_string());
    }
    let (channel_id, channel) = channel_for(state, &frame)?;
    let channel_id = channel_id.to_string();
    let guard = net_guard(state, &channel_id);
    let _net = guard.lock().await;
    let connection = channel.read().connection().ok_or(NOT_CONNECTED)?;

    let job_id = uuid::Uuid::new_v4().to_string();
    let (cancel, cancelled) = watch::channel(false);
    let frame = Arc::new(RwLock::new(CanFrame::from(frame)));
    let count = Arc::new(AtomicU64::new(0));

    // Going offline sets its request before it takes this lock to stop the
    // jobs, so a job is either refused here or already listed to be stopped.
    let mut jobs = state.periodic_jobs.write();
    refuse_when_going_offline(state)?;
    let task = tokio::spawn(cyclic_loop(
        emit.clone(),
        job_id.clone(),
        channel,
        connection,
        frame.clone(),
        count.clone(),
        Duration::from_millis(interval_ms),
        cancelled,
        state.frame_batcher.clone(),
    ));
    jobs.insert(
        job_id.clone(),
        PeriodicJob {
            channel_id,
            cancel,
            frame,
            count,
            task,
        },
    );
    Ok(job_id)
}

/// Stop one job and wait for it. Unknown ids are fine: the job already ended.
///
/// On a bus that can't take frames, for example because the other device is
/// off, the driver still holds some of the job's frames. They are dropped, or
/// they would all be sent when that device comes back.
pub async fn stop_job(state: &AppState, job_id: &str) {
    let channel_id = state
        .periodic_jobs
        .read()
        .get(job_id)
        .map(|job| job.channel_id.clone());
    for (id, task) in take_jobs(state, |id, _| id == job_id) {
        let _ = task.await;
        log::info!("Periodic transmit job {} stopped", id);
    }
    let channel = channel_id.and_then(|id| state.channel_manager.read().get_channel(&id));
    if let Some(channel) = channel {
        channel.write().discard_unsent();
    }
}

/// Replace the frame of a running job from its next tick. A job never changes
/// net; that needs a stop and a new start.
pub fn update_job(state: &AppState, job_id: &str, frame: FramePayload) -> Result<(), String> {
    let jobs = state.periodic_jobs.read();
    let job = jobs
        .get(job_id)
        .ok_or_else(|| format!("Job {} not found", job_id))?;
    if frame.channel.as_deref() != Some(job.channel_id.as_str()) {
        return Err("A running message cannot change net".to_string());
    }
    *job.frame.write() = CanFrame::from(frame);
    Ok(())
}

/// Start trace playback. Its frames go to the frontend only, not to hardware.
pub async fn start_playback(state: &AppState) -> Result<(), String> {
    let _gate = enter_gate(state)?;
    state.trace_player.write().await.start()?;

    let player = state.trace_player.clone();
    let batcher = state.frame_batcher.clone();
    let task = tokio::spawn(async move {
        loop {
            let next = player.write().await.get_next_frame();
            let Some((frame, delay)) = next else { break };
            tokio::time::sleep(delay).await;
            // The frame already has the correct channel set from bus mapping
            batcher.push(frame);
        }
    });
    if let Some(previous) = state.playback_task.lock().replace(task) {
        previous.abort();
    }
    Ok(())
}

/// Decides which failures of a job the user hears about: one for each run of
/// failures, and never two within `FAILURE_REPORT_INTERVAL`.
#[derive(Default)]
struct FailureReports {
    /// The current run of failures has been reported.
    reported: bool,
    last: Option<Instant>,
}

impl FailureReports {
    /// Whether to report the failure at `now`. A run that begins too soon after
    /// the last report is reported later, if it lasts.
    fn failed(&mut self, now: Instant) -> bool {
        let too_soon = self
            .last
            .is_some_and(|last| now.duration_since(last) < FAILURE_REPORT_INTERVAL);
        if self.reported || too_soon {
            return false;
        }
        self.reported = true;
        self.last = Some(now);
        true
    }

    fn worked(&mut self) {
        self.reported = false;
    }
}

/// Sends the job's frame on every tick until cancelled or its connection ends.
#[allow(clippy::too_many_arguments)]
async fn cyclic_loop(
    emit: EventEmitter,
    job_id: String,
    channel: Arc<RwLock<Channel>>,
    connection: u64,
    frame: Arc<RwLock<CanFrame>>,
    count: Arc<AtomicU64>,
    period: Duration,
    mut cancelled: watch::Receiver<bool>,
    batcher: FrameBatcher,
) {
    let mut interval = tokio::time::interval(period);
    // After a delay, never catch up with a burst.
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut reports = FailureReports::default();
    loop {
        tokio::select! {
            // Check for cancellation first, so a due tick can't win over it.
            biased;
            _ = cancelled.changed() => break,
            _ = interval.tick() => {}
        }

        let sent = {
            let mut channel = channel.write();
            if channel.connection() != Some(connection) {
                break;
            }
            // Re-read the shared frame each tick so live edits apply
            let frame = frame.read().clone();
            transmit(&mut channel, frame)
        };
        match sent {
            Ok(sent) => {
                reports.worked();
                count.fetch_add(1, Ordering::Relaxed);
                batcher.push(sent);
            }
            Err(e) => {
                if reports.failed(Instant::now()) {
                    log::warn!("Periodic transmit job {} can't send: {}", job_id, e);
                    emit(
                        "periodic-send-failed",
                        serde_json::json!({ "jobId": job_id, "error": e }),
                    );
                }
            }
        }
    }
}

/// Drains received frames from the channel and pushes them into the frame
/// batcher. Ends with the connection or when the interface fails.
async fn receive_loop(
    state: AppState,
    emit: EventEmitter,
    channel_id: String,
    channel: Arc<RwLock<Channel>>,
    connection: u64,
) {
    let mut interval = tokio::time::interval(Duration::from_millis(5));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    loop {
        interval.tick().await;

        let received = {
            let mut channel = channel.write();
            if channel.connection() != Some(connection) {
                break;
            }
            channel.receive_batch(RX_BATCH_SIZE)
        };

        match received {
            Ok(frames) => state.frame_batcher.push_many(frames),
            Err(e) => {
                // The channel is in its error state now, so nothing can send.
                log::error!("Channel {} receive failed: {}", channel_id, e);
                emit(
                    "channel-error",
                    serde_json::json!({ "channelId": channel_id, "error": e }),
                );
                // Closing waits for this loop, so it needs a task of its own.
                tokio::spawn(close_failed_net(
                    state,
                    emit,
                    channel_id.clone(),
                    channel,
                    connection,
                ));
                break;
            }
        }
    }

    log::info!("Receive loop ended for channel {}", channel_id);
}

/// Clean up after a lost device, unless the net has been reconnected or
/// replaced by another project's net since.
async fn close_failed_net(
    state: AppState,
    emit: EventEmitter,
    channel_id: String,
    channel: Arc<RwLock<Channel>>,
    connection: u64,
) {
    let guard = net_guard(&state, &channel_id);
    let _net = guard.lock().await;
    let current = state.channel_manager.read().get_channel(&channel_id);
    if !current.is_some_and(|current| Arc::ptr_eq(&current, &channel))
        || channel.read().last_connection() != connection
    {
        return;
    }
    if let Err(e) = close_net(&state, &emit, &channel_id).await {
        log::warn!("Channel {} did not close cleanly: {}", channel_id, e);
    }
}

/// Emits `bus-stats` for the channel every 100 ms until its connection ends.
async fn stats_loop(
    emit: EventEmitter,
    channel_id: String,
    channel: Arc<RwLock<Channel>>,
    connection: u64,
    bitrate: u32,
) {
    let mut interval = tokio::time::interval(Duration::from_millis(100));
    let mut last_bits_total = 0u64;
    let mut last_update_time = Instant::now();

    loop {
        interval.tick().await;

        let stats = {
            let mut channel = channel.write();
            if channel.connection() != Some(connection) {
                break;
            }

            // Bus load from the observed wire-bit rate
            let now = Instant::now();
            let elapsed = now.duration_since(last_update_time).as_secs_f64();
            if elapsed > 0.0 {
                let bits_delta = channel.stats.bits_total.saturating_sub(last_bits_total);
                channel
                    .stats
                    .update_bus_load(bits_delta as f64 / elapsed, bitrate);
                last_bits_total = channel.stats.bits_total;
                last_update_time = now;
            }

            ChannelBusStats {
                channel_id: channel_id.clone(),
                bus_state: channel.get_bus_state(),
                stats: channel.stats.clone(),
            }
        };

        match serde_json::to_value(stats) {
            Ok(payload) => emit("bus-stats", payload),
            Err(e) => log::error!("Failed to serialize bus stats: {}", e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::channel::ChannelState;
    use crate::core::dbc::DbcDatabase;
    use crate::core::trace_player::PlaybackState;
    use crate::hal::traits::{BusState, CanFilter, CanInterface, InterfaceInfo};
    use parking_lot::Mutex;
    use std::sync::atomic::AtomicBool;

    type Events = Arc<Mutex<Vec<(String, serde_json::Value)>>>;

    fn recording_emitter() -> (EventEmitter, Events) {
        let events: Events = Arc::default();
        let sink = events.clone();
        let emit: EventEmitter =
            Arc::new(move |name, payload| sink.lock().push((name.to_string(), payload)));
        (emit, events)
    }

    /// Every job id named by a `periodic-jobs-ended` event, repeats included.
    fn ended_jobs(events: &Events) -> Vec<String> {
        events
            .lock()
            .iter()
            .filter(|(name, _)| name == "periodic-jobs-ended")
            .flat_map(|(_, payload)| {
                serde_json::from_value::<Vec<String>>(payload["jobIds"].clone()).unwrap()
            })
            .collect()
    }

    fn frame(net: Option<&str>) -> FramePayload {
        FramePayload {
            id: 0x123,
            is_extended: false,
            is_remote: false,
            dlc: 2,
            data: vec![1, 2],
            channel: net.map(str::to_string),
        }
    }

    fn channel(state: &AppState, net: &str) -> Arc<RwLock<Channel>> {
        state.channel_manager.read().get_channel(net).unwrap()
    }

    fn channel_state(state: &AppState, net: &str) -> ChannelState {
        channel(state, net).read().state.clone()
    }

    fn tx_count(state: &AppState, net: &str) -> u64 {
        channel(state, net).read().stats.tx_count
    }

    fn task_count(state: &AppState, net: &str) -> usize {
        state.channel_tasks.lock().get(net).map_or(0, Vec::len)
    }

    async fn sleep_ms(ms: u64) {
        tokio::time::sleep(Duration::from_millis(ms)).await;
    }

    async fn wait_until(what: &str, condition: impl Fn() -> bool) {
        let started = Instant::now();
        while !condition() {
            assert!(
                started.elapsed() < Duration::from_secs(5),
                "timed out: {what}"
            );
            sleep_ms(1).await;
        }
    }

    /// Waits until something started after `users` were counted uses `shared`.
    /// Connecting and starting a job take a clone of the net guard, and a send
    /// takes one of the channel, only once they hold the gate. Trying the gate
    /// itself would briefly lock it and could refuse the very call waited for.
    async fn wait_for_new_user<T>(what: &str, shared: &Arc<T>, users: usize) {
        wait_until(what, || Arc::strong_count(shared) > users).await;
    }

    /// Stands in for hardware that can be unplugged.
    #[derive(Clone, Default)]
    struct FakeDevice {
        unplugged: Arc<AtomicBool>,
        refusing: Arc<AtomicBool>,
        /// Frames that wait for the bus
        unsent: Arc<AtomicUsize>,
    }

    impl CanInterface for FakeDevice {
        fn info(&self) -> InterfaceInfo {
            InterfaceInfo::default()
        }
        fn connect(&mut self, _bitrate: u32) -> Result<(), String> {
            Ok(())
        }
        fn disconnect(&mut self) -> Result<(), String> {
            Ok(())
        }
        fn is_connected(&self) -> bool {
            true
        }
        fn send(&mut self, _frame: &CanFrame) -> Result<(), String> {
            if self.refusing.load(Ordering::Relaxed) {
                return Err("queue full".to_string());
            }
            self.unsent.fetch_add(1, Ordering::Relaxed);
            Ok(())
        }
        fn discard_unsent(&mut self) -> Result<(), String> {
            self.unsent.store(0, Ordering::Relaxed);
            Ok(())
        }
        fn receive_batch(&mut self, _max: usize) -> Result<Vec<CanFrame>, String> {
            if self.unplugged.load(Ordering::Relaxed) {
                return Err("device lost".to_string());
            }
            Ok(Vec::new())
        }
        fn set_filter(&mut self, _filter: Option<CanFilter>) -> Result<(), String> {
            Ok(())
        }
        fn get_bus_state(&self) -> BusState {
            BusState::Active
        }
    }

    async fn connect_fake(state: &AppState, emit: &EventEmitter, net: &str, device: &FakeDevice) {
        connect(state, emit.clone(), net, "vcan0", 500_000)
            .await
            .unwrap();
        channel(state, net)
            .write()
            .replace_interface(Box::new(device.clone()));
    }

    #[tokio::test]
    async fn go_offline_stops_everything() {
        let state = AppState::default();
        let (emit, events) = recording_emitter();
        connect(&state, emit.clone(), "a", "vcan0", 500_000)
            .await
            .unwrap();
        connect(&state, emit.clone(), "b", "vcan1", 500_000)
            .await
            .unwrap();
        let mut jobs = vec![
            start_job(&state, &emit, frame(Some("a")), 10)
                .await
                .unwrap(),
            start_job(&state, &emit, frame(Some("b")), 10)
                .await
                .unwrap(),
        ];
        wait_until("both jobs send", || {
            tx_count(&state, "a") > 1 && tx_count(&state, "b") > 1
        })
        .await;

        drop(go_offline(&state, &emit).await);

        assert!(state.periodic_jobs.read().is_empty());
        assert!(state.channel_tasks.lock().is_empty());
        assert_eq!(channel_state(&state, "a"), ChannelState::Disconnected);
        assert_eq!(channel_state(&state, "b"), ChannelState::Disconnected);
        let mut ended = ended_jobs(&events);
        ended.sort();
        jobs.sort();
        assert_eq!(ended, jobs);

        let sent = (tx_count(&state, "a"), tx_count(&state, "b"));
        sleep_ms(100).await;
        assert_eq!((tx_count(&state, "a"), tx_count(&state, "b")), sent);
    }

    /// The frontend shows every net as disconnected when it hears this, so it
    /// must not come before that is true, nor after something could reconnect.
    #[tokio::test]
    async fn went_offline_is_reported_once_everything_has_stopped() {
        let state = AppState::default();
        let (record, events) = recording_emitter();
        let at_report = Arc::new(Mutex::new(Vec::new()));
        let emit: EventEmitter = {
            let (state, at_report) = (state.clone(), at_report.clone());
            Arc::new(move |name, payload| {
                if name == "went-offline" {
                    at_report.lock().push((
                        channel_state(&state, "a"),
                        state.playback_task.lock().is_none(),
                        enter_gate(&state).is_err(),
                    ));
                }
                record(name, payload);
            })
        };
        connect(&state, emit.clone(), "a", "vcan0", 500_000)
            .await
            .unwrap();
        *state.playback_task.lock() = Some(tokio::spawn(std::future::pending()));

        drop(go_offline(&state, &emit).await);

        assert_eq!(
            *at_report.lock(),
            [(ChannelState::Disconnected, true, true)]
        );
        let last = events.lock().last().cloned();
        assert_eq!(last, Some(("went-offline".to_string(), ().into())));
    }

    #[tokio::test]
    async fn nothing_starts_while_offline_guard_held() {
        let state = AppState::default();
        let (emit, _) = recording_emitter();
        connect(&state, emit.clone(), "a", "vcan0", 500_000)
            .await
            .unwrap();
        let refused = "bootCAN is going offline";

        let guard = go_offline(&state, &emit).await;
        let connected = connect(&state, emit.clone(), "a", "vcan0", 500_000).await;
        assert_eq!(connected.unwrap_err(), refused);
        let started = start_job(&state, &emit, frame(Some("a")), 10).await;
        assert_eq!(started.unwrap_err(), refused);
        let sent = send_once(&state, frame(Some("a"))).await;
        assert_eq!(sent.unwrap_err(), refused);

        drop(guard);
        connect(&state, emit.clone(), "a", "vcan0", 500_000)
            .await
            .unwrap();
    }

    /// The held gate stands in for a connect that has just opened the driver.
    #[tokio::test]
    async fn go_offline_waits_for_a_connect_in_progress() {
        let state = AppState::default();
        let (emit, _) = recording_emitter();
        let connecting = enter_gate(&state).unwrap();
        connect(&state, emit.clone(), "a", "vcan0", 500_000)
            .await
            .unwrap();

        let going_offline = {
            let (state, emit) = (state.clone(), emit.clone());
            tokio::spawn(async move { drop(go_offline(&state, &emit).await) })
        };
        sleep_ms(50).await;
        assert!(!going_offline.is_finished());
        assert_eq!(channel_state(&state, "a"), ChannelState::Connected);

        drop(connecting);
        going_offline.await.unwrap();
        assert_eq!(channel_state(&state, "a"), ChannelState::Disconnected);
        assert!(state.channel_tasks.lock().is_empty());
    }

    /// The gate stays held for as long as the driver takes to open.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn connect_holds_the_gate_until_the_driver_has_opened() {
        let state = AppState::default();
        let (emit, events) = recording_emitter();
        let opening = Arc::new(AtomicBool::new(false));
        let (open, wait_for_open) = std::sync::mpsc::channel::<()>();
        let channel = state.channel_manager.write().get_or_create_channel("a");
        channel.write().before_open = Some(Box::new({
            let (opening, wait_for_open) = (opening.clone(), Mutex::new(wait_for_open));
            move || {
                opening.store(true, Ordering::SeqCst);
                let _ = wait_for_open.lock().recv();
            }
        }));
        let connecting = {
            let (state, emit) = (state.clone(), emit.clone());
            tokio::spawn(async move { connect(&state, emit, "a", "vcan0", 500_000).await })
        };
        wait_until("driver opening", || opening.load(Ordering::SeqCst)).await;
        assert!(state.gate.try_write().is_err());

        let going_offline = {
            let (state, emit) = (state.clone(), emit.clone());
            tokio::spawn(async move { drop(go_offline(&state, &emit).await) })
        };
        sleep_ms(50).await;
        assert!(!going_offline.is_finished());
        assert!(events.lock().is_empty());

        open.send(()).unwrap();
        connecting.await.unwrap().unwrap();
        going_offline.await.unwrap();
        assert_eq!(channel.read().last_connection(), 1);
        assert_eq!(channel_state(&state, "a"), ChannelState::Disconnected);
        assert!(state.channel_tasks.lock().is_empty());
    }

    /// A connect that waits while its net is closing must not open the driver
    /// once going offline was requested.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn connect_queued_behind_a_disconnect_is_refused_when_going_offline() {
        let state = AppState::default();
        let (emit, _) = recording_emitter();
        connect(&state, emit.clone(), "a", "vcan0", 500_000)
            .await
            .unwrap();
        let channel = channel(&state, "a");
        let connection = channel.read().last_connection();
        let net = net_guard(&state, "a");
        // Keeps the disconnect waiting for the channel, with the net guard held.
        let held = channel.write();
        let disconnecting = {
            let (state, emit) = (state.clone(), emit.clone());
            tokio::spawn(async move { disconnect(&state, &emit, "a").await })
        };
        wait_until("disconnect under way", || net.try_lock().is_err()).await;
        let users = Arc::strong_count(&net);
        let connecting = {
            let (state, emit) = (state.clone(), emit.clone());
            tokio::spawn(async move { connect(&state, emit, "a", "vcan0", 500_000).await })
        };
        wait_for_new_user("connect queued", &net, users).await;
        let going_offline = {
            let (state, emit) = (state.clone(), emit.clone());
            tokio::spawn(async move { drop(go_offline(&state, &emit).await) })
        };
        wait_until("offline requested", || {
            state.offline_requests.load(Ordering::SeqCst) > 0
        })
        .await;
        drop(held);

        disconnecting.await.unwrap().unwrap();
        assert_eq!(
            connecting.await.unwrap().unwrap_err(),
            "bootCAN is going offline"
        );
        going_offline.await.unwrap();
        assert_eq!(channel.read().last_connection(), connection);
        assert!(state.channel_tasks.lock().is_empty());
    }

    /// Going offline while net B is still opening: its connect holds the gate,
    /// its net guard and its channel for as long as the driver takes.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn go_offline_stops_jobs_before_a_slow_connect_ends() {
        let state = AppState::default();
        let (emit, events) = recording_emitter();
        connect(&state, emit.clone(), "a", "vcan0", 500_000)
            .await
            .unwrap();
        let job = start_job(&state, &emit, frame(Some("a")), 1).await.unwrap();
        wait_until("job sends", || tx_count(&state, "a") > 1).await;

        let b_net = net_guard(&state, "b");
        let b_guard = b_net.lock().await;
        let b_users = Arc::strong_count(&b_net);
        let b_channel = state.channel_manager.write().get_or_create_channel("b");
        let b_channel = b_channel.write();
        let connecting = {
            let (state, emit) = (state.clone(), emit.clone());
            tokio::spawn(async move { connect(&state, emit, "b", "vcan1", 500_000).await })
        };
        wait_for_new_user("connect under way", &b_net, b_users).await;

        // This start is past the gate already, but not yet running.
        let a_net = net_guard(&state, "a");
        let a_guard = a_net.lock().await;
        let a_users = Arc::strong_count(&a_net);
        let starting = {
            let (state, emit) = (state.clone(), emit.clone());
            tokio::spawn(async move { start_job(&state, &emit, frame(Some("a")), 1).await })
        };
        wait_for_new_user("start under way", &a_net, a_users).await;

        let going_offline = {
            let (state, emit) = (state.clone(), emit.clone());
            tokio::spawn(async move { drop(go_offline(&state, &emit).await) })
        };
        wait_until("job reported", || !ended_jobs(&events).is_empty()).await;
        assert_eq!(ended_jobs(&events), vec![job]);
        let sent = tx_count(&state, "a");

        drop(a_guard);
        let refused = "bootCAN is going offline";
        assert_eq!(starting.await.unwrap().unwrap_err(), refused);
        let late = start_job(&state, &emit, frame(Some("a")), 1).await;
        assert_eq!(late.unwrap_err(), refused);
        sleep_ms(50).await;
        assert_eq!(tx_count(&state, "a"), sent);
        assert!(state.periodic_jobs.read().is_empty());
        assert!(!connecting.is_finished());
        assert!(!going_offline.is_finished());

        drop(b_channel);
        drop(b_guard);
        // The connect had not reached the driver yet, so it never opens it.
        assert_eq!(connecting.await.unwrap().unwrap_err(), refused);
        going_offline.await.unwrap();
        assert_eq!(channel_state(&state, "a"), ChannelState::Disconnected);
        assert_eq!(channel_state(&state, "b"), ChannelState::Disconnected);
        assert_eq!(channel(&state, "b").read().last_connection(), 0);
        assert_eq!(tx_count(&state, "a"), sent);

        // Going offline is over, so everything can start again.
        connect(&state, emit.clone(), "a", "vcan0", 500_000)
            .await
            .unwrap();
        start_job(&state, &emit, frame(Some("a")), 10)
            .await
            .unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn disconnect_does_not_wait_for_another_net() {
        let state = AppState::default();
        let (emit, events) = recording_emitter();
        connect(&state, emit.clone(), "a", "vcan0", 500_000)
            .await
            .unwrap();
        let job = start_job(&state, &emit, frame(Some("a")), 1).await.unwrap();

        let b_net = net_guard(&state, "b");
        let b_guard = b_net.lock().await;
        let b_users = Arc::strong_count(&b_net);
        let b_channel = state.channel_manager.write().get_or_create_channel("b");
        let b_channel = b_channel.write();
        let connecting = {
            let (state, emit) = (state.clone(), emit.clone());
            tokio::spawn(async move { connect(&state, emit, "b", "vcan1", 500_000).await })
        };
        wait_for_new_user("connect under way", &b_net, b_users).await;

        tokio::time::timeout(Duration::from_secs(5), disconnect(&state, &emit, "a"))
            .await
            .expect("net a must not wait for net b")
            .unwrap();
        assert_eq!(ended_jobs(&events), vec![job]);
        assert_eq!(channel_state(&state, "a"), ChannelState::Disconnected);
        assert!(!connecting.is_finished());

        drop(b_channel);
        drop(b_guard);
        connecting.await.unwrap().unwrap();
    }

    /// A send can wait for its net's channel while something else uses it.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn waiting_send_is_dropped_when_going_offline() {
        let state = AppState::default();
        let (emit, _) = recording_emitter();
        connect(&state, emit.clone(), "a", "vcan0", 500_000)
            .await
            .unwrap();
        let channel = channel(&state, "a");
        let held = channel.write();
        let users = Arc::strong_count(&channel);
        let sending = {
            let state = state.clone();
            tokio::spawn(async move { send_once(&state, frame(Some("a"))).await })
        };
        wait_for_new_user("send under way", &channel, users).await;
        let going_offline = {
            let (state, emit) = (state.clone(), emit.clone());
            tokio::spawn(async move { drop(go_offline(&state, &emit).await) })
        };
        sleep_ms(50).await;
        drop(held);

        assert_eq!(
            sending.await.unwrap().unwrap_err(),
            "bootCAN is going offline"
        );
        going_offline.await.unwrap();
        assert_eq!(channel.read().stats.tx_count, 0);
    }

    #[tokio::test]
    async fn slow_job_does_not_survive_quick_reconnect() {
        let state = AppState::default();
        let (emit, events) = recording_emitter();
        connect(&state, emit.clone(), "a", "vcan0", 500_000)
            .await
            .unwrap();
        let job = start_job(&state, &emit, frame(Some("a")), 2_000)
            .await
            .unwrap();
        wait_until("first send", || tx_count(&state, "a") == 1).await;

        disconnect(&state, &emit, "a").await.unwrap();
        connect(&state, emit.clone(), "a", "vcan0", 500_000)
            .await
            .unwrap();
        sleep_ms(2_500).await;

        assert_eq!(tx_count(&state, "a"), 0);
        assert_eq!(ended_jobs(&events), vec![job]);
    }

    #[tokio::test]
    async fn second_connect_is_refused() {
        let state = AppState::default();
        let (emit, _) = recording_emitter();
        connect(&state, emit.clone(), "a", "vcan0", 500_000)
            .await
            .unwrap();
        let second = connect(&state, emit.clone(), "a", "vcan1", 250_000).await;
        assert_eq!(second.unwrap_err(), "Net is already connected");
        assert_eq!(task_count(&state, "a"), 2);
        assert_eq!(channel(&state, "a").read().config.interface_id, "vcan0");
    }

    #[tokio::test]
    async fn sending_needs_an_explicit_connected_net() {
        let state = AppState::default();
        let (emit, _) = recording_emitter();
        connect(&state, emit.clone(), "a", "vcan0", 500_000)
            .await
            .unwrap();
        connect(&state, emit.clone(), "offline", "vcan1", 500_000)
            .await
            .unwrap();
        disconnect(&state, &emit, "offline").await.unwrap();

        for (net, error) in [
            (None, "Choose a net for this message"),
            (Some("unknown"), "Net is not connected"),
            (Some("offline"), "Net is not connected"),
        ] {
            assert_eq!(
                send_once(&state, frame(net)).await.unwrap_err(),
                error,
                "{net:?}"
            );
            let started = start_job(&state, &emit, frame(net), 10).await;
            assert_eq!(started.unwrap_err(), error, "{net:?}");
        }
        assert!(state.periodic_jobs.read().is_empty());
        assert!(state
            .channel_manager
            .read()
            .get_channel("unknown")
            .is_none());
        assert_eq!(tx_count(&state, "a"), 0);

        send_once(&state, frame(Some("a"))).await.unwrap();
        assert_eq!(tx_count(&state, "a"), 1);
    }

    #[tokio::test]
    async fn zero_cycle_time_is_refused() {
        let state = AppState::default();
        let (emit, _) = recording_emitter();
        connect(&state, emit.clone(), "a", "vcan0", 500_000)
            .await
            .unwrap();
        assert!(start_job(&state, &emit, frame(Some("a")), 0).await.is_err());
        assert!(state.periodic_jobs.read().is_empty());
    }

    #[tokio::test]
    async fn stopped_job_sends_nothing_more_and_is_not_reported() {
        let state = AppState::default();
        let (emit, events) = recording_emitter();
        connect(&state, emit.clone(), "a", "vcan0", 500_000)
            .await
            .unwrap();
        let job = start_job(&state, &emit, frame(Some("a")), 5).await.unwrap();
        wait_until("job sends", || tx_count(&state, "a") > 1).await;

        stop_job(&state, &job).await;
        let sent = tx_count(&state, "a");
        sleep_ms(50).await;
        assert_eq!(tx_count(&state, "a"), sent);

        disconnect(&state, &emit, "a").await.unwrap();
        assert!(ended_jobs(&events).is_empty());
    }

    /// The other device is off: nothing leaves the driver's queue.
    #[tokio::test]
    async fn stopping_a_job_drops_its_unsent_frames() {
        let state = AppState::default();
        let (emit, _) = recording_emitter();
        let device = FakeDevice::default();
        connect_fake(&state, &emit, "a", &device).await;
        let job = start_job(&state, &emit, frame(Some("a")), 5).await.unwrap();
        let unsent = || device.unsent.load(Ordering::Relaxed);
        wait_until("frames queue up", || unsent() > 2).await;

        stop_job(&state, &job).await;
        assert_eq!(unsent(), 0);
        sleep_ms(50).await;
        assert_eq!(unsent(), 0);

        // A job that has already ended leaves other frames alone.
        send_once(&state, frame(Some("a"))).await.unwrap();
        stop_job(&state, &job).await;
        assert_eq!(unsent(), 1);
    }

    #[tokio::test]
    async fn a_job_that_cannot_send_says_so_once_and_keeps_running() {
        let state = AppState::default();
        let (emit, events) = recording_emitter();
        let device = FakeDevice::default();
        connect_fake(&state, &emit, "a", &device).await;
        device.refusing.store(true, Ordering::Relaxed);
        let job = start_job(&state, &emit, frame(Some("a")), 2).await.unwrap();
        let failures = || {
            let events = events.lock();
            let failures = events
                .iter()
                .filter(|(name, _)| name == "periodic-send-failed");
            failures
                .map(|(_, payload)| payload.clone())
                .collect::<Vec<_>>()
        };
        let expected = [serde_json::json!({ "jobId": job, "error": "queue full" })];

        wait_until("failure reported", || !failures().is_empty()).await;
        sleep_ms(50).await;
        assert_eq!(failures(), expected);
        assert!(state.periodic_jobs.read().contains_key(&job));

        // It sends again by itself. Failing again so soon is not reported.
        device.refusing.store(false, Ordering::Relaxed);
        wait_until("job sends again", || tx_count(&state, "a") > 1).await;
        device.refusing.store(true, Ordering::Relaxed);
        sleep_ms(50).await;
        assert_eq!(failures(), expected);

        stop_job(&state, &job).await;
        assert!(state.periodic_jobs.read().is_empty());
        assert!(ended_jobs(&events).is_empty());
    }

    #[test]
    fn a_run_of_failures_is_reported_once_and_not_too_often() {
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        let mut reports = FailureReports::default();
        assert!(reports.failed(at(0)));
        // Still the same run, however long it lasts
        assert!(!reports.failed(at(1)));
        assert!(!reports.failed(at(60)));

        reports.worked();
        assert!(reports.failed(at(61)));
        reports.worked();
        assert!(!reports.failed(at(62)));
        reports.worked();
        assert!(!reports.failed(at(70)));
        // This run is still going on when it may be reported
        assert!(reports.failed(at(71)));
        assert!(!reports.failed(at(90)));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_delayed_job_does_not_catch_up_with_a_burst() {
        let state = AppState::default();
        let (emit, _) = recording_emitter();
        connect(&state, emit.clone(), "a", "vcan0", 500_000)
            .await
            .unwrap();
        start_job(&state, &emit, frame(Some("a")), 100)
            .await
            .unwrap();
        wait_until("job sends", || tx_count(&state, "a") > 0).await;

        let channel = channel(&state, "a");
        let mut held = channel.write();
        std::thread::sleep(Duration::from_secs(1));
        held.stats.tx_count = 0;
        let released = Instant::now();
        drop(held);
        sleep_ms(50).await;
        let sent = tx_count(&state, "a");
        // The waiting frame, the tick that came due, and those due since
        let due = released.elapsed().as_millis() as u64 / 100;
        assert!(sent <= 3 + due, "{sent} sent after {due} periods");
    }

    #[tokio::test]
    async fn running_job_cannot_be_edited_onto_another_net() {
        let state = AppState::default();
        let (emit, _) = recording_emitter();
        connect(&state, emit.clone(), "a", "vcan0", 500_000)
            .await
            .unwrap();
        let job = start_job(&state, &emit, frame(Some("a")), 5).await.unwrap();
        assert!(update_job(&state, &job, frame(None)).is_err());
        assert!(update_job(&state, &job, frame(Some("b"))).is_err());
        update_job(&state, &job, frame(Some("a"))).unwrap();
    }

    /// Bypasses the job clean-up to prove a job checks its own connection.
    #[tokio::test]
    async fn job_never_sends_on_a_later_connection() {
        let state = AppState::default();
        let (emit, _) = recording_emitter();
        connect(&state, emit.clone(), "a", "vcan0", 500_000)
            .await
            .unwrap();
        start_job(&state, &emit, frame(Some("a")), 20)
            .await
            .unwrap();
        wait_until("job sends", || tx_count(&state, "a") > 0).await;
        {
            let channel = channel(&state, "a");
            let mut channel = channel.write();
            let config = channel.config.clone();
            channel.disconnect().unwrap();
            channel.connect(config).unwrap();
        }
        sleep_ms(100).await;
        assert_eq!(channel_state(&state, "a"), ChannelState::Connected);
        assert_eq!(tx_count(&state, "a"), 0);
    }

    /// Race 1. A job that is slow to stop keeps the disconnect half done,
    /// with the clean-up past and the channel still connected. That is when a
    /// new job could slip in and be left behind.
    #[tokio::test]
    async fn job_started_during_disconnect_leaves_no_orphan() {
        let state = AppState::default();
        let (emit, events) = recording_emitter();
        connect(&state, emit.clone(), "a", "vcan0", 500_000)
            .await
            .unwrap();
        let (finish, finished) = tokio::sync::oneshot::channel::<()>();
        state.periodic_jobs.write().insert(
            "slow".to_string(),
            PeriodicJob {
                channel_id: "a".to_string(),
                cancel: watch::channel(false).0,
                frame: Arc::default(),
                count: Arc::default(),
                task: tokio::spawn(async move {
                    let _ = finished.await;
                }),
            },
        );

        let disconnecting = {
            let (state, emit) = (state.clone(), emit.clone());
            tokio::spawn(async move { disconnect(&state, &emit, "a").await })
        };
        wait_until("jobs taken", || state.periodic_jobs.read().is_empty()).await;
        assert_eq!(channel_state(&state, "a"), ChannelState::Connected);
        let starting = {
            let (state, emit) = (state.clone(), emit.clone());
            tokio::spawn(async move { start_job(&state, &emit, frame(Some("a")), 1).await })
        };
        sleep_ms(50).await;
        finish.send(()).unwrap();
        disconnecting.await.unwrap().unwrap();

        let late = starting.await.unwrap();
        assert_eq!(late.unwrap_err(), "Net is not connected");
        assert!(state.periodic_jobs.read().is_empty());
        assert_eq!(ended_jobs(&events), vec!["slow"]);
        connect(&state, emit.clone(), "a", "vcan0", 500_000)
            .await
            .unwrap();
        sleep_ms(50).await;
        assert_eq!(tx_count(&state, "a"), 0);
    }

    /// Race 2.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn simultaneous_connects_open_the_net_once() {
        let state = AppState::default();
        let (emit, _) = recording_emitter();
        for _ in 0..50 {
            let attempts: Vec<_> = ["vcan0", "vcan1"]
                .into_iter()
                .map(|interface| {
                    let (state, emit) = (state.clone(), emit.clone());
                    tokio::spawn(
                        async move { connect(&state, emit, "a", interface, 500_000).await },
                    )
                })
                .collect();
            let mut refused = Vec::new();
            for attempt in attempts {
                refused.extend(attempt.await.unwrap().err());
            }
            assert_eq!(refused, vec!["Net is already connected"]);
            assert_eq!(task_count(&state, "a"), 2);
            disconnect(&state, &emit, "a").await.unwrap();
            assert_eq!(task_count(&state, "a"), 0);
        }
    }

    #[tokio::test]
    async fn lost_device_ends_its_jobs() {
        let state = AppState::default();
        let (emit, events) = recording_emitter();
        let device = FakeDevice::default();
        connect_fake(&state, &emit, "a", &device).await;
        connect(&state, emit.clone(), "b", "vcan1", 500_000)
            .await
            .unwrap();
        let job = start_job(&state, &emit, frame(Some("a")), 5).await.unwrap();
        let other = start_job(&state, &emit, frame(Some("b")), 5).await.unwrap();

        device.unplugged.store(true, Ordering::Relaxed);
        wait_until("clean-up", || task_count(&state, "a") == 0).await;
        wait_until("job report", || !ended_jobs(&events).is_empty()).await;

        assert_eq!(ended_jobs(&events), vec![job]);
        assert!(events
            .lock()
            .iter()
            .any(|(name, payload)| name == "channel-error"
                && payload["channelId"] == "a"
                && payload["error"] == "device lost"));
        assert!(state.periodic_jobs.read().contains_key(&other));
        assert_eq!(channel_state(&state, "b"), ChannelState::Connected);

        connect(&state, emit.clone(), "a", "vcan0", 500_000)
            .await
            .unwrap();
        sleep_ms(50).await;
        assert_eq!(tx_count(&state, "a"), 0);
    }

    /// Race 3. The delays put the disconnect before, during and after the
    /// receive loop (5 ms period) notices the lost device.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn device_loss_during_disconnect_reports_each_job_once() {
        let state = AppState::default();
        let (emit, events) = recording_emitter();
        let mut jobs = Vec::new();
        for round in 0..120u64 {
            let device = FakeDevice::default();
            connect_fake(&state, &emit, "a", &device).await;
            jobs.push(start_job(&state, &emit, frame(Some("a")), 1).await.unwrap());

            device.unplugged.store(true, Ordering::Relaxed);
            tokio::time::sleep(Duration::from_micros(round % 12 * 500)).await;
            tokio::time::timeout(Duration::from_secs(5), disconnect(&state, &emit, "a"))
                .await
                .expect("disconnect must not deadlock")
                .unwrap();
            assert!(state.periodic_jobs.read().is_empty());
            assert_eq!(task_count(&state, "a"), 0);

            // Late clean-up of the lost connection must not touch a new one.
            connect(&state, emit.clone(), "a", "vcan0", 500_000)
                .await
                .unwrap();
            sleep_ms(5).await;
            assert_eq!(channel_state(&state, "a"), ChannelState::Connected);
            assert_eq!(task_count(&state, "a"), 2);
            assert_eq!(tx_count(&state, "a"), 0);
            disconnect(&state, &emit, "a").await.unwrap();
        }
        assert_eq!(ended_jobs(&events), jobs);
        assert!(events
            .lock()
            .iter()
            .any(|(name, _)| name == "channel-error"));
    }

    #[tokio::test]
    async fn late_clean_up_leaves_a_new_connection_alone() {
        let state = AppState::default();
        let (emit, events) = recording_emitter();
        let device = FakeDevice::default();
        connect_fake(&state, &emit, "a", &device).await;
        let job = start_job(&state, &emit, frame(Some("a")), 5).await.unwrap();

        // Queue the reconnect ahead of the lost connection's clean-up.
        let guard = net_guard(&state, "a");
        let held = guard.lock().await;
        let reconnecting = {
            let (state, emit) = (state.clone(), emit.clone());
            tokio::spawn(async move { connect(&state, emit, "a", "vcan0", 500_000).await })
        };
        tokio::task::yield_now().await;
        device.unplugged.store(true, Ordering::Relaxed);
        wait_until("device loss", || {
            events
                .lock()
                .iter()
                .any(|(name, _)| name == "channel-error")
        })
        .await;
        drop(held);

        reconnecting.await.unwrap().unwrap();
        sleep_ms(50).await;
        assert_eq!(channel_state(&state, "a"), ChannelState::Connected);
        assert_eq!(task_count(&state, "a"), 2);
        assert_eq!(tx_count(&state, "a"), 0);
        assert_eq!(ended_jobs(&events), vec![job]);
    }

    #[tokio::test]
    async fn go_offline_stops_playback() {
        let path = std::env::temp_dir().join(format!("bootcan-{}.csv", uuid::Uuid::new_v4()));
        let lines: Vec<String> = (0..500)
            .map(|i| format!("{:.3},123,false,false,1,01,rx,a", i as f64 * 0.005))
            .collect();
        std::fs::write(&path, lines.join("\n")).unwrap();
        let state = AppState::default();
        let (emit, _) = recording_emitter();
        let loaded = state
            .trace_player
            .write()
            .await
            .load_file(path.clone(), None, None)
            .await;
        std::fs::remove_file(&path).unwrap();
        loaded.unwrap();

        start_playback(&state).await.unwrap();
        sleep_ms(50).await;
        assert!(!state.frame_batcher.drain().is_empty());

        let guard = go_offline(&state, &emit).await;
        assert_eq!(
            state.trace_player.read().await.get_state(),
            PlaybackState::Stopped
        );
        state.frame_batcher.drain();
        sleep_ms(50).await;
        assert!(state.frame_batcher.drain().is_empty());
        assert!(start_playback(&state).await.is_err());
        drop(guard);
        start_playback(&state).await.unwrap();
    }

    #[tokio::test]
    async fn reset_stops_a_running_job_and_forgets_the_nets() {
        let state = AppState::default();
        let (emit, events) = recording_emitter();
        connect(&state, emit.clone(), "a", "vcan0", 500_000)
            .await
            .unwrap();
        state
            .dbc_databases
            .write()
            .insert("a".to_string(), DbcDatabase::new());
        let job = start_job(&state, &emit, frame(Some("a")), 5).await.unwrap();
        wait_until("job sends", || tx_count(&state, "a") > 1).await;
        let old_channel = channel(&state, "a");

        reset(&state, &emit).await;

        assert_eq!(ended_jobs(&events), vec![job]);
        assert!(state.periodic_jobs.read().is_empty());
        assert!(state.channel_tasks.lock().is_empty());
        assert!(state.dbc_databases.read().is_empty());
        assert!(state.channel_manager.read().channels().is_empty());

        // Neither frames still queued for the lists nor new ones on the bus.
        let counts = || {
            let channel = old_channel.read();
            (channel.stats.tx_count, channel.stats.rx_count)
        };
        let before = counts();
        sleep_ms(100).await;
        assert!(state.frame_batcher.drain().is_empty());
        assert_eq!(counts(), before);

        // The next project can use the same net.
        connect(&state, emit.clone(), "a", "vcan0", 500_000)
            .await
            .unwrap();
        sleep_ms(50).await;
        assert_eq!(tx_count(&state, "a"), 0);
    }

    /// A net opened after a reset starts counting its connections again, so the
    /// number alone can't tell it from the net that was lost before.
    #[tokio::test]
    async fn clean_up_from_before_a_reset_leaves_the_new_net_alone() {
        let state = AppState::default();
        let (emit, _) = recording_emitter();
        connect(&state, emit.clone(), "a", "vcan0", 500_000)
            .await
            .unwrap();
        let old_channel = channel(&state, "a");
        let old_connection = old_channel.read().last_connection();
        reset(&state, &emit).await;
        connect(&state, emit.clone(), "a", "vcan0", 500_000)
            .await
            .unwrap();
        assert_eq!(
            channel(&state, "a").read().last_connection(),
            old_connection
        );

        close_failed_net(state.clone(), emit, "a".into(), old_channel, old_connection).await;

        assert_eq!(channel_state(&state, "a"), ChannelState::Connected);
        assert_eq!(task_count(&state, "a"), 2);
    }
}
