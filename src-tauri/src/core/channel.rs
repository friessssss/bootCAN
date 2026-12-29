use super::bus_stats::BusStats;
use super::filter::FilterSet;
use super::message::CanFrame;
use super::trace_buffer::TraceRecorder;
use crate::hal::traits::CanInterface;
use crate::hal::virtual_can::VirtualCanInterface;
use parking_lot::RwLock;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

/// Connection state for a CAN channel
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChannelState {
    Disconnected,
    Connecting,
    Connected,
    Error(String),
}

/// Configuration for a CAN channel
#[derive(Debug, Clone)]
pub struct ChannelConfig {
    pub interface_id: String,
    pub bitrate: u32,
    pub listen_only: bool,
}

impl Default for ChannelConfig {
    fn default() -> Self {
        Self {
            interface_id: String::new(),
            bitrate: 500_000,
            listen_only: false,
        }
    }
}

/// A single CAN channel representing a connection to a CAN interface
pub struct Channel {
    pub id: String,
    pub config: ChannelConfig,
    pub state: ChannelState,
    pub stats: BusStats,
    interface: Option<Box<dyn CanInterface>>,
    start_time: Option<Instant>,
    filter: FilterSet,
    /// Background trace. Recording is gated inside the recorder, so this can
    /// stay attached across start/stop.
    recorder: Option<TraceRecorder>,
    /// Number of the latest successful connection; see `connection`.
    last_connection: u64,
    /// Called when the driver is about to open, to stand in for a slow one.
    #[cfg(test)]
    pub before_open: Option<Box<dyn FnMut() + Send + Sync>>,
}

impl Channel {
    /// Create a new channel
    pub fn new(id: String) -> Self {
        Self {
            id,
            config: ChannelConfig::default(),
            state: ChannelState::Disconnected,
            stats: BusStats::new(),
            interface: None,
            start_time: None,
            filter: FilterSet::default(),
            recorder: None,
            last_connection: 0,
            #[cfg(test)]
            before_open: None,
        }
    }

    /// Attach the app-wide trace recorder. Frames are stored only while it is running.
    pub fn attach_recorder(&mut self, recorder: TraceRecorder) {
        self.recorder = Some(recorder);
    }

    /// Number of the current connection, or None when not connected. Every
    /// connection gets a new number, so background work can tell whether the
    /// connection it was started on is still the current one.
    pub fn connection(&self) -> Option<u64> {
        (self.state == ChannelState::Connected).then_some(self.last_connection)
    }

    /// Number of the latest connection, even if it has ended.
    pub fn last_connection(&self) -> u64 {
        self.last_connection
    }

    /// Id of the interface this channel has open. It stays open after a
    /// receive error, until the channel is disconnected.
    pub fn held_interface(&self) -> Option<&str> {
        self.interface
            .is_some()
            .then_some(self.config.interface_id.as_str())
    }

    /// Swap the driver of a connected channel for a fake one.
    #[cfg(test)]
    pub fn replace_interface(&mut self, interface: Box<dyn CanInterface>) {
        self.interface = Some(interface);
    }

    /// Connect to the CAN interface. Returns the new connection's number.
    pub fn connect(&mut self, config: ChannelConfig) -> Result<u64, String> {
        self.state = ChannelState::Connecting;
        self.config = config.clone();

        // Create appropriate interface based on ID
        let interface: Box<dyn CanInterface> = if config.interface_id.starts_with("vcan") {
            Box::new(VirtualCanInterface::new(&config.interface_id))
        } else if config.interface_id.starts_with("can") {
            #[cfg(target_os = "linux")]
            {
                use crate::hal::socketcan::SocketCanInterface;
                Box::new(SocketCanInterface::new(&config.interface_id))
            }
            #[cfg(not(target_os = "linux"))]
            {
                return Err("SocketCAN is only available on Linux".to_string());
            }
        } else if config.interface_id.starts_with("pcan") {
            #[cfg(any(target_os = "windows", target_os = "macos"))]
            {
                use crate::hal::pcan::PcanInterface;
                Box::new(PcanInterface::new(&config.interface_id))
            }
            #[cfg(target_os = "linux")]
            {
                // On Linux, prefer SocketCAN for PCAN devices
                return Err("On Linux, PCAN devices should be accessed via SocketCAN".to_string());
            }
        } else {
            return Err(format!("Unknown interface type: {}", config.interface_id));
        };

        #[cfg(test)]
        if let Some(before_open) = &mut self.before_open {
            before_open();
        }

        // Store the interface and connect
        self.interface = Some(interface);

        if let Some(ref mut iface) = self.interface {
            match iface.connect(config.bitrate) {
                Ok(()) => {
                    self.state = ChannelState::Connected;
                    self.start_time = Some(Instant::now());
                    self.stats.reset();
                    self.last_connection += 1;
                    Ok(self.last_connection)
                }
                Err(e) => {
                    self.state = ChannelState::Error(e.clone());
                    self.interface = None;
                    Err(e)
                }
            }
        } else {
            Err("Interface not initialized".to_string())
        }
    }

    /// Disconnect from the CAN interface. The channel always ends up
    /// disconnected, even if the driver reports an error.
    pub fn disconnect(&mut self) -> Result<(), String> {
        self.state = ChannelState::Disconnected;
        self.start_time = None;
        match self.interface.take() {
            Some(mut iface) => iface.disconnect(),
            None => Ok(()),
        }
    }

    /// Send a CAN frame
    pub fn send(&mut self, frame: CanFrame) -> Result<(), String> {
        if self.state != ChannelState::Connected {
            return Err("Channel not connected".to_string());
        }

        if let Some(ref mut iface) = self.interface {
            iface.send(&frame)?;
            self.stats.record_tx(frame.dlc);

            if let Some(recorder) = &self.recorder {
                let mut sent_frame = frame;
                sent_frame.direction = "tx".to_string();
                sent_frame.channel = self.id.clone();
                if let Some(start) = self.start_time {
                    sent_frame.timestamp = start.elapsed().as_secs_f64();
                }
                recorder.record(&sent_frame);
            }

            Ok(())
        } else {
            Err("No interface connected".to_string())
        }
    }

    /// Drop frames that the driver could not send yet; see
    /// [`CanInterface::discard_unsent`].
    pub fn discard_unsent(&mut self) {
        if let Some(iface) = &mut self.interface {
            if let Err(e) = iface.discard_unsent() {
                log::warn!("Channel {} kept unsent frames: {}", self.id, e);
            }
        }
    }

    /// Drain up to `max` received frames (non-blocking).
    ///
    /// Stamps channel/direction, records stats and applies the software filter.
    /// Driver-provided (hardware) timestamps are preserved; frames without one
    /// (timestamp == 0.0) are stamped with time-since-connect.
    ///
    /// An `Err` means the interface failed fatally (e.g. device unplugged).
    pub fn receive_batch(&mut self, max: usize) -> Result<Vec<CanFrame>, String> {
        if self.state != ChannelState::Connected {
            return Ok(Vec::new());
        }

        let Some(ref mut iface) = self.interface else {
            return Ok(Vec::new());
        };

        let raw = match iface.receive_batch(max) {
            Ok(frames) => frames,
            Err(e) => {
                self.stats.record_error();
                self.state = ChannelState::Error(e.clone());
                return Err(e);
            }
        };

        let mut out = Vec::with_capacity(raw.len());
        for mut frame in raw {
            self.stats.record_rx(frame.dlc);
            frame.direction = "rx".to_string();
            frame.channel = self.id.clone();
            if frame.timestamp == 0.0 {
                if let Some(start) = self.start_time {
                    frame.timestamp = start.elapsed().as_secs_f64();
                }
            }
            // Trace the bus itself. The receive-list filter only affects the UI.
            if let Some(recorder) = &self.recorder {
                recorder.record(&frame);
            }
            if self.filter.matches(&frame) {
                out.push(frame);
            }
        }
        Ok(out)
    }

    /// Current bus state as reported by the interface driver.
    pub fn get_bus_state(&self) -> crate::hal::traits::BusState {
        self.interface
            .as_ref()
            .map(|i| i.get_bus_state())
            .unwrap_or_default()
    }

    /// Get current timestamp relative to connection start
    pub fn get_timestamp(&self) -> f64 {
        self.start_time
            .map(|t| t.elapsed().as_secs_f64())
            .unwrap_or(0.0)
    }

    /// Set filter for this channel
    pub fn set_filter(&mut self, filter: FilterSet) {
        self.filter = filter;
    }

    /// Get current filter
    pub fn get_filter(&self) -> &FilterSet {
        &self.filter
    }
}

/// Manager for multiple CAN channels
pub struct ChannelManager {
    channels: HashMap<String, Arc<RwLock<Channel>>>,
    active_channel: Option<String>,
}

impl ChannelManager {
    /// Create a new channel manager
    pub fn new() -> Self {
        Self {
            channels: HashMap::new(),
            active_channel: None,
        }
    }

    /// Get or create a channel
    pub fn get_or_create_channel(&mut self, id: &str) -> Arc<RwLock<Channel>> {
        self.channels
            .entry(id.to_string())
            .or_insert_with(|| Arc::new(RwLock::new(Channel::new(id.to_string()))))
            .clone()
    }

    /// Get the active channel
    pub fn get_active_channel(&self) -> Option<Arc<RwLock<Channel>>> {
        self.active_channel
            .as_ref()
            .and_then(|id| self.channels.get(id))
            .cloned()
    }

    /// Set the active channel
    pub fn set_active_channel(&mut self, id: &str) {
        if self.channels.contains_key(id) {
            self.active_channel = Some(id.to_string());
        }
    }

    /// Every channel, connected or not.
    pub fn channels(&self) -> Vec<Arc<RwLock<Channel>>> {
        self.channels.values().cloned().collect()
    }

    /// Get all channel IDs
    pub fn get_channel_ids(&self) -> Vec<String> {
        self.channels.keys().cloned().collect()
    }

    /// Remove a channel
    pub fn remove_channel(&mut self, id: &str) {
        self.channels.remove(id);
        if self.active_channel.as_deref() == Some(id) {
            self.active_channel = None;
        }
    }

    /// Get a channel by ID
    pub fn get_channel(&self, id: &str) -> Option<Arc<RwLock<Channel>>> {
        self.channels.get(id).cloned()
    }
}

impl Default for ChannelManager {
    fn default() -> Self {
        Self::new()
    }
}
