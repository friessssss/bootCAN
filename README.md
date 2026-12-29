# bootCAN

A modern, cross-platform CAN network monitoring and analysis tool built with Rust and React.
It sends and receives classic CAN frames. CAN FD is not supported yet.

**Version 0.4.0**

## Features

### Core Functionality
- **PCAN Explorer-style Receive/Transmit window**: aggregated receive list with symbolic names, sortable columns, value-change highlighting, and expandable live signal rows; full-width transmit table with cyclic + manual (spacebar) sending
- **Signal-level transmit editing**: compose payloads by typing physical signal values (with enum dropdowns); bytes are encoded through the symbol file, with a synced raw-hex view
- **Nets**: PCAN-style named bus definitions (name + bitrate + symbol file) bound to auto-detected hardware; nets persist in the project when the device is unplugged
- **Hardware auto-detection**: attached PCAN-USB devices are probed and hot-plug is detected live
- **Advanced Filtering**: Filter messages by ID, DLC, direction, extended ID and remote frame, matching all rules or any of them
- **Dual View Modes**: aggregated Overview and chronological Trace (virtualized for huge traces)
- **Signal Plotting & Visualization**: Real-time and trace-based plotting of decoded CAN signals

### DBC/SYM File Support
- **DBC File Parsing**: Load and parse standard DBC (Database CAN) files
- **SYM File Parsing**: Support for SYM format files
- **Signal Decoding**: Automatic signal extraction and decoding from loaded DBC/SYM files
- **Live Signal Rows**: View decoded signals with physical values, units, and value names

### Signal Plotting & Visualization
- **Real-time Signal Plotting**: Visualize decoded CAN signals in real-time with live updating charts
- **Trace File Plotting**: Import and plot signals from TRC/CSV trace files with fast parallel processing
- **Multi-Signal Support**: Plot up to 10 signals simultaneously with distinct colors
- **Interactive Charts**: Zoom, pan, and cursor-based value inspection with time interpolation
- **Time Window Controls**: Adjustable time windows (10s, 20s, 30s, 60s, 5min, 10min, All)
- **Signal Selection**: Searchable multi-select signal picker with channel filtering
- **Performance Optimized**: Parallel processing for fast trace file loading and signal decoding

### Trace Management
- **Background Trace**: Record CAN traffic while the receive/transmit window stays open, then export PEAK TRC, MCAP, or CSV
- **Trace Playback**: Load and replay recorded trace files with adjustable playback speed
- **Trace Import**: Fast import of large trace files (TRC/CSV) with progress indicators
- **Trace Export**: Save the retained trace as PEAK `.trc` (v2.1), Lightship `CanFrameV1` MCAP, or CSV
- **Project Save/Load**: Save and restore complete project configurations

### Interface Support
- **SocketCAN** (Linux): Native support for Linux SocketCAN interfaces
- **PCAN USB** (macOS via PCBUSB, Windows via PCANBasic.dll — both loaded at runtime): real driver integration with hardware timestamps (event-driven receive on macOS, polling on Windows)
- **Virtual CAN**: Built-in virtual CAN interface for testing and development

### Statistics & Monitoring
- **Real-time Bus Statistics**: Monitor bus load, message counts, and cycle times
- **Per-Channel Metrics**: Individual statistics for each CAN channel
- **Error Monitoring**: Track bus errors and connection status
- **Message Counters**: View message frequency and cycle time statistics

## Technology Stack

- **Backend**: Rust with Tauri 2.0
- **Frontend**: React 18 + TypeScript + Tailwind CSS
- **State Management**: Zustand
- **Charting**: uPlot (lightweight, high-performance canvas-based charts)
- **Parallel Processing**: Rayon (Rust) for multi-threaded signal decoding and file parsing
- **CAN Interfaces**: SocketCAN (Linux), PCAN-Basic API (Windows/macOS), Virtual CAN
- **File Formats**: DBC, SYM, CSV, TRC

## Prerequisites

### All Platforms
- [Node.js](https://nodejs.org/) 22.12+, which includes npm
- [Rust](https://rustup.rs/) 1.101, installed automatically by rustup

### Linux (SocketCAN)
```bash
# Install can-utils for testing
sudo apt install can-utils

# Create a virtual CAN interface for testing
sudo modprobe vcan
sudo ip link add dev vcan0 type vcan
sudo ip link set up vcan0
```

### macOS (PCAN-USB)
bootCAN needs macOS 12 or later and comes with the driver, UV Software's PCBUSB library. The first
launch opens a setup screen that checks the driver and the adapter. If the driver is missing, click
**Install driver**. This needs no password, restart or internet connection. The driver goes into
bootCAN's own folder, `~/Library/Application Support/com.bootcan.app/drivers/pcbusb/`.

Once both are ready, choose a bitrate and click **Create your first net**. bootCAN doesn't connect
until you click **Connect**. You can also continue without an adapter and use the virtual CAN
interfaces. To see the screen again, click **Check setup** at the right of the toolbar.

bootCAN uses its own copy of the driver if one is installed. Otherwise it uses PCBUSB 0.12.2 or
newer from `/usr/local/lib/` or `/opt/homebrew/lib/`. It never changes the copies there. To install
one there yourself:
1. From https://github.com/mac-can/PCBUSB-Library/releases, download
   `macOS_Library_for_PCANUSB_*.tar.gz` for your macOS version: 0.13.1 for macOS 15 or later, 0.13
   for macOS 12 to 14. Do not take the `OS_X_` package, which is Intel only
2. Unpack it, then in the `PCBUSB` folder run this, with the real version number in place of
   `<version>`:

   ```bash
   sudo mkdir -p /usr/local/lib && sudo cp libPCBUSB.<version>.dylib /usr/local/lib/libPCBUSB.dylib
   ```

The app loads the library at runtime. It runs fine without it (virtual CAN only) and
shows attached PCAN-USB devices automatically once the library and device are present.

### Windows (PCAN)
On Windows 10 or 11 with an Intel or AMD (x64) processor, the same setup screen installs the driver.
**Install driver** downloads PEAK's official installer (about 182 MB), checks that PEAK signed it and
runs it. Windows asks for permission. If the signature can't be confirmed, bootCAN doesn't run the
installer and opens PEAK's website instead.

On other PCs, or to install it yourself, get the device driver from
[PEAK's website](https://www.peak-system.com/support/downloads/drivers/) with PCAN-Basic included, or
run `winget install PEAKSystem.PEAKDrivers`. bootCAN needs the `PCANBasic.dll` that comes with it.

## Installation

```bash
# Clone the repository
git clone <repository-url>
cd bootCAN

# Install frontend dependencies
npm install

# Run in development mode
npm run tauri dev

# Build for production
npm run tauri build
```

## Project Structure

```
bootCAN/
├── src/                          # React frontend
│   ├── components/               # UI components
│   │   ├── Toolbar.tsx          # Recording, export, projects, setup and updates
│   │   ├── NetManager.tsx       # Nets, their devices and symbol files
│   │   ├── FilterPanel.tsx      # Filter rules
│   │   ├── MonitorWindow.tsx    # Receive list or trace above the transmit list
│   │   ├── ReceiveList.tsx      # Overview: one row for each message ID
│   │   ├── TraceList.tsx        # Trace: every frame in order
│   │   ├── TraceManager.tsx     # Trace playback
│   │   ├── TransmitTable.tsx    # Transmit list
│   │   ├── TransmitEditor.tsx   # Transmit message editor
│   │   ├── PlotPanel.tsx        # Signal plotting and visualization
│   │   ├── SignalSelector.tsx   # Signal selection for plotting
│   │   ├── SetupScreen.tsx      # Driver and adapter setup
│   │   └── UpdateDialog.tsx     # Updates
│   ├── stores/                   # Zustand state management
│   │   ├── canStore.ts          # Main application state
│   │   ├── setupStore.ts        # Setup screen state
│   │   └── updateStore.ts       # Update state
│   └── App.tsx                   # Main application component
├── src-tauri/                    # Rust backend
│   ├── src/
│   │   ├── core/                 # Core CAN logic
│   │   │   ├── dbc/             # DBC/SYM parsing
│   │   │   │   ├── parser.rs    # DBC file parser
│   │   │   │   ├── sym_parser.rs # SYM file parser
│   │   │   │   └── models.rs    # Data models
│   │   │   ├── trace_player.rs  # Trace file playback (with parallel parsing)
│   │   │   ├── bus_stats.rs     # Bus statistics
│   │   │   └── message.rs       # CAN message models
│   │   ├── hal/                 # Hardware abstraction layer
│   │   │   ├── socketcan.rs     # SocketCAN implementation
│   │   │   ├── pcan.rs          # PCAN implementation
│   │   │   ├── virtual_can.rs   # Virtual CAN implementation
│   │   │   └── traits.rs        # Interface traits
│   │   └── commands.rs          # Tauri IPC commands (with batch decoding)
│   └── Cargo.toml
├── package.json
└── README.md
```

## Usage

### Getting Started

1. **Add a net**: Click **Add** under **Nets** in the left sidebar. A net is a named bus
2. **Choose a device**: Pick the PCAN adapter, SocketCAN interface or virtual CAN interface for the net
3. **Set the bitrate**: From 10 kbit/s to 1 Mbit/s
4. **Attach a symbol file**: Click **Attach symbol file** and choose a `.dbc` or `.sym` file to decode signals
5. **Connect**: Click **Connect** to start receiving

### Monitoring Messages

- **Overview**: One row for each message ID, with its count and cycle time
- **Trace**: Every recorded frame in order
- **Find a message**: Type an ID or name in the box above the receive list
- **Filters**: Click **Add** under the filters in the left sidebar to filter by ID, DLC, direction, extended ID or remote frame
- **Pause/Resume**: Pause freezes the display. A trace keeps recording

### Working with DBC/SYM Files

1. Click **Attach symbol file** on a net and choose a `.dbc` or `.sym` file
2. Expand a message in the receive list to see its signals with physical values, units and value names

### Transmitting Messages

1. Click **New Message** in the transmit list below the receive list
2. Choose the net, then set the ID, DLC, data or signal values, and the cycle time. Use 0 to send only by hand
3. Send the message once with its send button, or click its row and press the spacebar. Start a cyclic message with its play button
4. Sent messages appear in the trace with the direction "TX"

### Signal Plotting

**Real-time Plotting:**
1. Switch to the **Plot** tab in the toolbar
2. Click "Add Signal" to open the signal selector
3. Search and select signals to plot (multi-select with checkboxes)
4. Signals will plot in real-time as messages arrive
5. Use controls to pause, clear data, or adjust time window

**Trace File Plotting:**
1. Switch to the **Plot** tab
2. Attach DBC/SYM files to the nets used in the trace
3. Select signals to plot using "Add Signal"
4. Click "Import Trace" and select a TRC or CSV file
5. Progress bars show file loading and signal decoding progress
6. Chart displays all selected signals with interactive cursor

**Plot Controls:**
- **Time Window**: Adjust view window (10s, 20s, 30s, 60s, 5min, 10min, All)
- **Pause/Resume**: Pause real-time updates to inspect data
- **Clear Data**: Clear all plotted data
- **Cursor**: Hover to see interpolated values at any time point

### Trace Management

**Recording:**
1. Click **Record** in the toolbar. The receive/transmit window stays open and the trace keeps running if you switch to Overview or Plot.
2. Pause only freezes the display. The trace keeps capturing.
3. Click **Stop**. The frames stay in the buffer.
4. Click **Export** and choose PEAK TRC, MCAP, or CSV.

**Playback:**
1. Switch to **Trace** and click **Load Trace** to select a recorded trace file
2. Use playback controls (Play, Pause, Stop)
3. Adjust playback speed with the speed slider
4. Monitor playback progress in the status display

### Exporting Data

- **Export Trace**: Click "Export" to write the retained trace as PEAK TRC, MCAP (`CanFrameV1`), or CSV
- **Save a project**: Click **Save** to save the nets, their symbol files, the filters and the transmit list
- **Open a project**: Click **Open** to restore a saved project

## Development

### Running Tests

```bash
# Rust backend tests
cd src-tauri
cargo test

# Frontend tests
npm test
```

### Building for Release

The project includes a build script to generate platform-specific releases:

```bash
# Build for this Mac. On Windows, use the Windows build below
npm run build:release
# or
./build.sh

# Build for macOS (generates a .dmg for Apple silicon)
npm run build:macos
# or
./build.sh macos

# Build for Windows (generates .exe/.msi)
npm run build:windows
# or
./build.sh windows

# Build for all platforms (macOS + Windows)
npm run build:all
# or
./build.sh all
```

Built releases will be placed in the `releases/` directory:
- **macOS**: `.dmg` file for Apple silicon (aarch64). There is no build for Intel Macs
- **Windows**: `.exe` installer and `.msi` package

**Note**: Cross-compiling Windows builds from macOS requires:
```bash
rustup target add x86_64-pc-windows-msvc
```

For best results, build Windows releases on a Windows machine or use CI/CD.

## Supported Hardware

| Interface | Platform | Status |
|-----------|----------|--------|
| Virtual CAN | All | ✅ Full support |
| SocketCAN | Linux | ✅ Full support |
| PCAN USB | Windows | ⚠️ Untested (requires PCAN-Basic; polling receive) |
| PCAN USB | macOS | ✅ Full support (driver included) |

## File Format Support

| Format | Type | Status |
|--------|------|--------|
| DBC | Database CAN | ✅ Full support |
| SYM | Symbol file | ✅ Full support |
| CSV | Trace export/import | ✅ Full support |
| TRC | PEAK PCAN-Trace 2.1 | ✅ Record, export, and playback |
| MCAP | Decoded `can/Message` topics, `can/0x…` for unknown IDs | ✅ Export |

## License

MIT License - see [LICENSE](LICENSE) for details. The CAN drivers are not part of bootCAN and have
their own licenses - see [THIRD-PARTY.md](THIRD-PARTY.md).

## Roadmap

### Planned Features
- [ ] Python scripting engine
- [ ] UDS diagnostics module
- [ ] MF4 (MDF) file format support
- [ ] Advanced signal analysis tools (FFT, statistics, etc.)
- [ ] Custom message templates
- [ ] Export plots to image/PDF
- [ ] Signal comparison and diff tools

### Completed Features
- [x] DBC file parsing and signal decoding
- [x] SYM file format support
- [x] Trace file import/export (CSV, TRC)
- [x] Trace playback with speed control
- [x] Multi-channel support
- [x] Project save/load
- [x] Real-time bus statistics
- [x] Advanced filtering
- [x] Signal plotting and visualization (v0.2.0)
  - [x] Real-time signal plotting
  - [x] Trace file plotting with parallel processing
  - [x] Multi-signal support with interactive charts
  - [x] Time window controls and cursor-based inspection
