//! Finds PEAK adapters over USB, which works before any driver is installed

use nusb::MaybeFuture;
use serde::Serialize;
use std::sync::Once;

/// USB vendor ID of PEAK-System
const PEAK_VENDOR_ID: u16 = 0x0C72;

/// Name of an adapter that isn't in the list below
pub const UNKNOWN_MODEL: &str = "PEAK adapter";

/// A PEAK adapter plugged into this computer
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UsbAdapter {
    pub product_id: u16,
    pub model: String,
}

pub fn model_name(product_id: u16) -> String {
    match product_id {
        0x000C => "PCAN-USB",
        0x000D => "PCAN-USB Pro",
        0x0011 => "PCAN-USB Pro FD",
        0x0012 => "PCAN-USB FD",
        0x0013 => "PCAN-Chip USB",
        0x0014 => "PCAN-USB X6",
        _ => UNKNOWN_MODEL,
    }
    .to_string()
}

/// Lists the attached PEAK adapters without opening any of them.
///
/// Returns an empty list if USB can't be listed. Blocks, so call it from
/// `spawn_blocking` in async code.
pub fn attached_adapters() -> Vec<UsbAdapter> {
    static LOG_ERROR: Once = Once::new();

    match nusb::list_devices().wait() {
        Ok(devices) => devices
            .filter(|device| device.vendor_id() == PEAK_VENDOR_ID)
            .map(|device| UsbAdapter {
                product_id: device.product_id(),
                model: model_name(device.product_id()),
            })
            .collect(),
        Err(e) => {
            LOG_ERROR.call_once(|| log::warn!("Could not list USB devices: {}", e));
            Vec::new()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_each_known_adapter() {
        assert_eq!(model_name(0x000C), "PCAN-USB");
        assert_eq!(model_name(0x000D), "PCAN-USB Pro");
        assert_eq!(model_name(0x0011), "PCAN-USB Pro FD");
        assert_eq!(model_name(0x0012), "PCAN-USB FD");
        assert_eq!(model_name(0x0013), "PCAN-Chip USB");
        assert_eq!(model_name(0x0014), "PCAN-USB X6");
    }

    #[test]
    fn unknown_product_gets_a_generic_name() {
        assert_eq!(model_name(0x0000), "PEAK adapter");
        assert_eq!(model_name(0xFFFF), "PEAK adapter");
    }
}
