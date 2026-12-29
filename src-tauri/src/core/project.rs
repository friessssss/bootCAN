//! The project file: its format, version check and migration.

use super::message::FramePayload;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Version written to new project files.
pub const PROJECT_VERSION: &str = "2.0";
/// Files with a higher major version need a newer bootCAN.
const NEWEST_MAJOR_VERSION: u32 = 2;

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

/// Whether a message must match all filter rules or any of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FilterLogic {
    And,
    Or,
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
    pub signal_values: Option<HashMap<String, f64>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectFile {
    pub version: String,
    pub nets: Vec<ProjectNet>,
    pub filters: Vec<ProjectFilter>,
    /// Files from before bootCAN 0.4 don't have it, and those versions ignore it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter_logic: Option<FilterLogic>,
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
        version: PROJECT_VERSION.to_string(),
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
        filter_logic: None,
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

/// Read a project file's contents. Accepts versions 1.0 and 2.0, and always
/// returns the current format.
pub fn parse_project(contents: &str) -> Result<ProjectFile, String> {
    let invalid = |e: serde_json::Error| format!("This file isn't a valid bootCAN project: {e}");

    let raw: serde_json::Value = serde_json::from_str(contents).map_err(invalid)?;
    let version = raw.get("version").and_then(|v| v.as_str()).unwrap_or("1.0");
    let major = version.split('.').next().and_then(|m| m.parse().ok());
    if major.is_some_and(|major: u32| major > NEWEST_MAJOR_VERSION) {
        return Err(format!(
            "This project was saved by a newer version of bootCAN (file version {version}). \
             Update bootCAN to open it."
        ));
    }

    if version.starts_with('2') {
        let project: ProjectFile = serde_json::from_value(raw).map_err(invalid)?;
        Ok(ProjectFile {
            version: PROJECT_VERSION.to_string(),
            ..project
        })
    } else {
        let v1: ProjectFileV1 = serde_json::from_value(raw).map_err(invalid)?;
        log::info!("Migrating project file from version 1.0 to 2.0");
        Ok(migrate_project_v1(v1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn version_2_round_trips() {
        let file = json!({
            "version": "2.0",
            "nets": [{
                "id": "net_1",
                "name": "Powertrain",
                "bitrate": 250_000,
                "assignedDeviceId": "vcan0",
                "symbolFilePath": "/no/longer/there.sym",
                "comment": "bench"
            }],
            "filters": [{ "data": { "type": "idRange", "idMin": 1, "idMax": 2 } }],
            "filterLogic": "or",
            "transmitRows": [{
                "id": "row_1",
                "name": "Heartbeat",
                "comment": "slow",
                "netId": "net_1",
                "canId": 0x123,
                "isExtended": true,
                "isRemote": false,
                "dlc": 2,
                "data": [1, 255],
                "cycleMs": 100,
                "signalValues": { "speed": 1.5 }
            }]
        });
        let project = parse_project(&file.to_string()).unwrap();
        assert_eq!(serde_json::to_value(project).unwrap(), file);
    }

    #[test]
    fn filter_logic_is_optional() {
        let file = json!({ "version": "2.0", "nets": [], "filters": [], "transmitRows": [] });
        let project = parse_project(&file.to_string()).unwrap();
        assert_eq!(project.filter_logic, None);
        assert_eq!(serde_json::to_value(project).unwrap(), file);
    }

    #[test]
    fn version_1_migrates() {
        let file = json!({
            "version": "1.0",
            "channels": [{
                "id": "ch_1",
                "name": "Channel 1",
                "interfaceId": "vcan0",
                "bitrate": 500_000,
                "dbcFile": "/tmp/a.dbc"
            }],
            "transmitJobs": [{
                "id": "job_1",
                "frame": {
                    "id": 0x1AB,
                    "isExtended": false,
                    "isRemote": false,
                    "dlc": 1,
                    "data": [7],
                    "channel": "ch_1"
                },
                "intervalMs": 20
            }]
        });
        let project = parse_project(&file.to_string()).unwrap();
        assert_eq!(
            serde_json::to_value(project).unwrap(),
            json!({
                "version": "2.0",
                "nets": [{
                    "id": "ch_1",
                    "name": "Channel 1",
                    "bitrate": 500_000,
                    "assignedDeviceId": "vcan0",
                    "symbolFilePath": "/tmp/a.dbc",
                    "comment": null
                }],
                "filters": [],
                "transmitRows": [{
                    "id": "job_1",
                    "name": "0x1AB",
                    "comment": "",
                    "netId": "ch_1",
                    "canId": 0x1AB,
                    "isExtended": false,
                    "isRemote": false,
                    "dlc": 1,
                    "data": [7],
                    "cycleMs": 20,
                    "signalValues": null
                }]
            })
        );
    }

    #[test]
    fn newer_versions_are_refused() {
        assert_eq!(
            parse_project(r#"{ "version": "3.0" }"#).unwrap_err(),
            "This project was saved by a newer version of bootCAN (file version 3.0). \
             Update bootCAN to open it."
        );
        // Not mistaken for version 1 or 2 by its first digit.
        for version in ["10.0", "20.1"] {
            let file = json!({ "version": version, "nets": [], "filters": [], "transmitRows": [] });
            let error = parse_project(&file.to_string()).unwrap_err();
            assert!(error.contains("newer version"), "{version}: {error}");
        }
    }

    #[test]
    fn damaged_files_are_refused() {
        for contents in [
            "",
            "not json",
            r#"{ "version": "2.0", "nets": ["#,
            "[]",
            "{}",
            r#"{ "version": "1.0" }"#,
            r#"{ "version": "2.0", "nets": [{ "id": 1 }], "filters": [], "transmitRows": [] }"#,
        ] {
            let error = parse_project(contents).unwrap_err();
            assert!(
                error.starts_with("This file isn't a valid bootCAN project"),
                "{contents}: {error}"
            );
        }
    }
}
