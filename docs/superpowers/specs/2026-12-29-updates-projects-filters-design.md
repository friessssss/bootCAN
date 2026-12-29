# bootCAN 0.4 and 0.5: setup, updates, projects, filters

Status: approved by Zach on 2026-12-29.

"Decided" marks what Zach chose. "My call" marks what the design fills in; any of those can be changed.

## Why

bootCAN is meant to replace PCAN Explorer for daily work. Today every launch starts empty, filters are confusing and sometimes wrong, and a new version has to be downloaded by hand. Someone new, especially on a Mac, also has to find and install a CAN driver before anything works.

**Goals**

1. An installed copy on macOS or Windows can update itself.
2. Launching bootCAN puts you back in your last project: nets, filters and transmit list, with or without the dongle.
3. Nets connect on their own when their dongle is present (Decided).
4. Filtering is obvious to use, reversible, and never loses data.
5. The first launch checks the computer and sets up the PCAN driver for you, on macOS and Windows, in 0.4.0 (Decided).

**Must never happen**

- Frames are transmitted without a visible row that can stop them.
- A net connects by itself when the attached dongle conflicts with the saved one, or when more than one could be meant.
- An update, a crash or a missing file loses project content.
- A filter changes what is recorded, exported or plotted.

**Not in these releases**

Auto-connect settings per net, named or multiple filters, plot signals or window layout in the project, opening a project by double-clicking its file, a beta update channel, Intel Mac builds, Windows on ARM, driver setup for other CAN brands or for Linux, paid code signing, CAN FD.

## Approaches considered

| Choice | Options | Picked |
|---|---|---|
| Release shape | One big release, or updates first and features second | Two releases. Everyone needs one manual install either way, and 0.5 then tests the updater for real. |
| Saving | Save everything continuously, or explicit Save plus a recovery copy | Explicit Save. It matches PCAN Explorer, and experiments don't overwrite a good project. |
| Filtering | Patch the rules panel, or replace it with a filter that only affects the view | Replace. The rules panel discards frames before they reach the app window, which causes most of the bugs. |
| Hosting updates | Own server, or GitHub Releases | GitHub Releases. The repo is public, so it's free and already in use. |
| Mac driver | Download it, ask for a system-wide install, or include it in bootCAN | Include it. Its license allows this, it adds about 1 MB, and it needs no password or internet. |
| Windows driver | Include it, use winget, or download from PEAK on request | Download from PEAK on request. It's about 182 MB, changes often, and winget isn't on every PC. |
| Going online | Wait for a click, or connect automatically | Automatic (Decided). |

## Before 0.4: release the dongle fix

The fix (https://github.com/friessssss/bootCAN/pull/4) is merged. Release it as 0.3.5. The published 0.3.4 Mac app cannot load the PCAN library, and an auto-update replaces the whole app, so updates must not start from a build with that fault. First-launch setup on Mac depends on the same fix.

The Mac driver link in the app, the README and the release notes is dead. Correct all three before releasing 0.3.5. This branch also needs the latest main merged in.

## Release 0.4: first-launch setup

### What you see

The first time 0.4 or later opens on a computer, it shows a setup screen instead of the empty main window. The checks run by themselves.

```
Set up this Mac for CAN

 !  Driver    Not installed                      [ Install driver ]
              Free, by UV Software (MacCAN). License
              No password or restart needed.
 …  Adapter   PCAN-USB FD found, waiting for the driver

 [ Continue without an adapter ]
```

- **Driver:** installed and working, missing, too old, or present but not working, with the real reason.
- **Adapter:** updates live as you plug it in. It is recognized even before the driver exists, so "nothing plugged in" and "plugged in but needs its driver" are never confused.
- **Ready:** when both are green, it offers **Create your first net** with the adapter filled in and a bitrate to choose, or **Start**. It does not connect to the bus (my call).
- If everything already works, you see green ticks and one button.
- No adapter is not an error. You can continue and use the virtual interfaces.
- "Ready" means the driver works and an adapter was found. It does not claim the bus works, which also depends on bitrate, wiring and termination.
- Afterwards the same screen is available as **Help → Check Setup…** in the menu, not in the toolbar. If the driver stops working later, a notice links to it; the screen does not take over again.
- It replaces today's silent failure: a missing driver currently looks the same as no adapter.

### On a Mac

- One click, a few seconds: no Terminal, password, restart or internet.
- bootCAN includes MacCAN's PCBUSB packages, complete and unmodified as the license requires: 0.13.1 for macOS 15 and later, 0.13 for macOS 12 to 14. bootCAN's minimum becomes macOS 12 (my call).
- It unpacks the right one into its own Application Support folder and loads it from there. It checks the file against a known fingerprint at install and before every load.
- An existing copy elsewhere on the Mac is never changed. It is used if it loads and is 0.12.2 or newer. Otherwise bootCAN offers its own.
- The screen covers what trips up newcomers:
  - If macOS asks to allow the accessory, click Allow.
  - A PCAN-USB FD's light stays off when first plugged in, and that is normal.
  - Only one app can use an adapter at a time.
  - A PCAN-USB Pro FD has only its first channel on a Mac.

### On Windows

- One click, one Windows permission prompt, and normally no restart. The card says beforehand that it's PEAK's official driver, about 182 MB, for PEAK adapters only, and that it also installs PEAK's own tools such as PCAN-View.
- bootCAN downloads the installer from PEAK's website, with progress and Cancel. Before running it, it verifies that Windows trusts the signature and that PEAK signed it. If not, it doesn't run it and opens PEAK's page instead.
- It installs both the driver and PCANBasic, and never restarts the PC itself.
- What counts is a fresh check afterwards, not what the installer reports:
  - Permission declined: **Try again**.
  - Restart required: it says so.
  - Adapter still not working: unplug and replug it, then restart the PC.
- An older working driver is accepted. Below 5.1.4 it suggests an update, because that version fixed security problems.
- If the same driver version is installed but damaged, bootCAN opens PEAK's page rather than rerunning the installer, unless testing shows a rerun is safe.
- For company PCs there is a link and command to give to IT.
- Windows on ARM, or versions older than Windows 10, get an explanation and a link to PEAK instead of the button.

### How it works

- One backend check reports library, driver, adapter and versions separately. The setup screen and the main window both use it.
- Only a successful library load is remembered. Today a failure is remembered until restart, so a newly installed driver would go unnoticed. If one copy is unusable, the next location is tried.
- Adapters are detected over USB by PEAK's vendor ID (0x0C72), without needing the driver.
- Each install is one fixed backend command. The app window never gets general permission to run programs.
- The Mac driver is kept as a plain resource so the build doesn't re-sign and alter it.
- Credits and both driver licenses are reachable from the setup screen, which states that installing means accepting them and that bootCAN isn't affiliated with PEAK or MacCAN.
- The README says bootCAN is MIT licensed, but the repo has no license file. Add one, with the included Mac driver listed under its own license.

### What setup can't fix

Before bootCAN opens for the first time, macOS still makes people choose **Open Anyway** in System Settings, and Windows may show a SmartScreen warning. That happens before any of our code runs. Only paid signing removes it: an Apple Developer ID for Mac, a certificate for Windows. Until then the download page needs clear steps.

## Release 0.4: updates

### What you see

- At launch bootCAN checks for a newer version in the background. On a first launch this waits until setup is finished. If the check fails, for example offline, nothing is shown.
- If there is one, the toolbar shows **Update available**. Clicking it shows the version, the release notes, and **Update and restart** or **Later**.
- "Check for updates" is also available by clicking the version label, which will be visible at every window size. This one does report errors.
- With auto-connect you will usually be online when an update appears, so the button never installs behind your back:
  - Nets connected: the button reads **Disconnect and update**, and lists the nets.
  - Recording: updating is unavailable until you stop the recording. If the retained trace holds frames, the dialog warns they will be lost.
  - Unsaved project (from 0.5): you are asked to save first.
- If the Mac app is running from the disk image or a temporary location, it says to move bootCAN to Applications first.
- The update is downloaded and verified first. Nets go offline only just before installing, and auto-connect (from 0.5) is suspended from that moment.
- If anything fails before installation starts, you stay on the current version and the dialog links to the release page. Nets that were taken offline need a click to reconnect.
- On Windows bootCAN has already closed when the installer runs, so it can't report a failure there. It notes the pending version first; if the next launch is still the old version, it says the update didn't finish.

### How it works

- Use Tauri's updater plugin, 2.13.2 or later, because older versions can lose the Mac app if an install fails. This requires moving the Tauri crates, npm packages and CLI up together from 2.9, as its own first step with a regression pass.
- Drive the flow from Rust. On Windows the installer step ends the process immediately, so cleanup must run before it.
- Endpoint: `https://github.com/friessssss/bootCAN/releases/latest/download/latest.json`.
- **Going offline safely.** One backend routine blocks new connections and cyclic jobs, cancels every running job and waits for it to stop, disconnects every channel and ends its loops, and stops playback. Updates use it in 0.4.
- **Safety fix brought forward (my call).** Opening a project in 0.4 also uses that routine, so old cyclic messages can no longer keep transmitting. The new file is read and checked first; if it is bad, nothing changes. Disconnecting a net or losing its device also cancels its jobs and marks its rows paused.
- **No sending without a net.** The backend currently falls back to the active net when a message names none. That fallback is removed: a send or cyclic start must name an existing, connected net.
- 0.4 shows a clear message when a project file is from a newer version, instead of failing silently.

### Release pipeline

- Signing: `createUpdaterArtifacts` is on in the release workflow only. Local and pull-request builds stay unsigned and never see the key. Secrets are `TAURI_SIGNING_PRIVATE_KEY` and `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`.
- Pin `tauri-action` to a fixed version and turn off its own `latest.json`. The two platform builds can overwrite each other's copy. The publish job, which already waits for both, writes one file from the uploaded signatures.
- That file has entries for `darwin-aarch64`, `windows-x86_64-nsis`, `windows-x86_64-msi`, and `windows-x86_64` pointing to the NSIS installer. URLs use the release tag, not "latest".
- Before publishing, CI fails if an entry is missing, a signature does not verify against the public key in the app, or the tag, `package.json`, `Cargo.toml` and `tauri.conf.json` versions differ.
- Keep both Windows installers (my call). Each updates with its own kind.
- Release notes carry a short "what's new" for the update dialog, and 0.4's say that older versions need this one manual install.

### What only Zach can do

Read the exact signer name from PEAK's installer on a Windows PC, because the setup check depends on it. Help test on a real Windows PC.

Create the signing key, add the two secrets to GitHub, and keep a copy of the key and password somewhere other than GitHub. If they are lost, installed copies can never be updated again. The public key goes in the app's config.

## Release 0.5: projects

### What you see

- A **Project** menu in the toolbar, on both tabs: New, Open, Save, Save As, Recent. Standard shortcuts work.
- The title bar shows the project name and marks unsaved changes. Work not yet saved is "Untitled".
- The last project reopens at launch. If its file is missing or unreadable, bootCAN starts empty and says why; the entry stays in Recent.
- New, Open, closing the window and Cmd+Q ask **Save / Don't Save / Cancel** when there are unsaved changes.
- If the save fails or you cancel its file picker, whatever asked for it (New, Open, quit, update) is cancelled too.
- Only one copy of bootCAN runs at a time. Starting it again brings the open window forward.
- Save and open errors appear on screen.
- Opening a project while recording requires stopping the recording first. If a trace is retained, the prompt says it will be cleared.

### What a project holds

Nets (name, bitrate, comment, symbol file, saved interface), the transmit list, the filter, and which net is active. Cyclic rows always load paused, with counts at zero.

Unsaved changes are detected by comparing the saved fields only. Runtime changes such as counters, connection status and an automatically learned dongle identity do not count.

### File format

- Still `.bootcan` JSON, now version 3.0 (my call). Bootcan 0.3 refuses a 3.0 file; with a 2.x number it would open it and strip the new parts on save.
- Versions 1.0 and 2.0 still open. They become 3.0 only when you save.
- Newer major versions are refused with a clear message.
- Saves go to a temporary file first and then replace the original, one at a time.
- Files are checked on open: IDs, lengths, bitrates, duplicate ids and links to nets that don't exist. Repairable problems are fixed and reported.
- Signal values that are not finite numbers are refused in the editor and dropped before every save, since one would otherwise block saving.

### Recovery

- Unsaved work is copied to a separate recovery file shortly after each change. It is deleted after a successful Save or a Don't Save, and settled before an update installs, so an update never looks like a crash.
- Opening counts as finished only after the first round of automatic connections ends. That way a crash inside the PCAN driver is caught too.
- If the last run crashed with unsaved work, or never finished opening its project, the next launch shows one prompt: restore unsaved work (if any), open the last saved version, or start empty. After such a crash the project opens offline and you click Connect (my call), so a bad project can't trap bootCAN in a crash loop.
- An old recovery file is kept until you restore or discard it. New work uses its own file.

### Symbol files

- Stored as a path relative to the project, plus the absolute path as a fallback. This lets a folder move between Mac and Windows.
- A missing or unreadable file keeps its path. The net shows "symbol file missing" with **Locate**.
- Detaching a file, deleting a net or opening another project also removes the symbols from the backend.

### Transmit list and deleted nets

Deleting a net stops its cyclic messages and keeps its rows as "Unassigned" (my call). The editor offers Unassigned explicitly. An Unassigned row can never transmit. Changing a row to Unassigned, or to a net that isn't connected, stops and pauses it.

### Interfaces and missing hardware

Each net saves a snapshot of its interface: type, model name, device ID, hardware GUID when available, controller number, and last driver slot. A net without its dongle shows, for example, "PCAN-USB FD, ID 5, not connected". If the PCAN library isn't installed, it says that instead.

Matching runs on project open, when a dongle appears, when a connection is lost, and when the computer wakes. A net with no saved interface never takes part. One PCAN adapter serves one net.

First, a net that is connected keeps its adapter. So does a net whose dongle was matched or chosen this session, for as long as that dongle stays attached. Losing the connection ends that hold. The rest are matched in this order:

1. Virtual and SocketCAN interfaces match by exact name. On a system without SocketCAN, such a net shows "not available on this system".
2. If both sides have a GUID, GUID plus controller number decides, whatever the device ID says.
3. Otherwise a real device ID plus controller number decides, if it is unique. 0, 255 and 0xFFFFFFFF mean "never set" and are not real IDs. An unknown controller number is accepted only for single-channel models.
4. Otherwise it is a match only if all of these hold:
   - Exactly one unmatched PCAN net and exactly one unmatched adapter remain.
   - The project is just opening, or that adapter has just been attached. Removing another dongle, or deleting or disconnecting a net, never triggers this rule.
   - Nothing conflicts. A different model, GUID or real device ID is a conflict. So is a net saved with a real ID facing an adapter that reports none, or whose ID can't be read. A GUID missing on only one side is not a conflict, because the Mac library can't read it.
   - No other adapter that can't be told apart from this one has been attached during this session.
5. Anything else is unclear. The net shows **Choose dongle** and stays offline.

Rule 4 matters: one ordinary dongle with no ID set, the common case, still connects by itself. The slot number is never proof. Two dongles with no ID set can't be told apart, so bootCAN asks, and suggests giving them different device IDs in PEAK's tools.

**Remaining risk:** if you swap one dongle with no ID for another of the same model while bootCAN is closed, it can't notice, and will connect. Setting a device ID removes that risk.

Choosing a dongle replaces the saved snapshot. An automatic match may fill in empty fields but never replaces existing ones.

### Connecting automatically (Decided)

- When a project opens, every matched net connects at its saved bitrate.
- A net whose dongle is plugged in later, or comes back after an unplug or Mac sleep, connects then (my call).
- Each net is either set to connect by itself or not:
  - Opening a project, or clicking Connect, turns this on.
  - Disconnecting it yourself, changing its dongle or bitrate, or adding it as a new net turns it off until you click Connect or reopen the project (my call).
- One attempt each time a dongle appears. A dongle has appeared if it was absent at the last check, or if a net lost its connection and, once that connection is fully closed, the dongle is available. A failed attempt shows its reason and is not repeated in a loop.
- A dongle in use by another program shows as such and is not attempted. When it is released, that allows one attempt. Status changes caused by bootCAN itself are ignored.
- Connecting never starts transmission. Cyclic rows stay paused after every open and reconnect.
- A wrong bitrate can still disturb a live bus, because bootCAN joins as an active node. The net card shows bus warnings and errors.
- Connects, disconnects, net deletion and project opening go through one queue. If a net or project is gone by the time its connection completes, that connection is closed at once.

## Release 0.5: filters

### What you see

One bar above the message list replaces both the rules panel and the current search box. Overview and Trace share it.

```
[ EngineData, 0x100-0x1FF      ]  Net: All   RX|TX|Both
Hidden: 3   Showing 12 of 48   On/Off   Clear
```

- Separate entries with commas; a message matching any entry is shown.
  - `0x123` is that exact ID.
  - `0x100-0x1FF` is a range. A range that ends below its start is invalid.
  - Anything else matches part of a symbolic name or hex ID, as the search box does now.
- The entry you are still typing matches loosely, so `0x1` keeps `0x123` in view. It becomes exact after a comma, Enter or leaving the box. Invalid entries are marked and ignored.
- Net and RX/TX narrow the result further.
- Right-click a message for **Hide**, **Show only this** and **Add to shown**. Hidden and shown-only messages appear as removable chips.
- **Show only this** replaces all typed entries and chips. **Add to shown** is available only when the list is already limited to certain messages.
- Messages that appear later show up normally when others are hidden. With "show only", they stay out.
- On/Off suspends the filter without losing it. If the filter hides everything, the list says so and offers Clear.
- In a live Trace that has outgrown its window, the count reads "of the last 20,000". Loaded trace files are filtered in full.

### How it behaves

- The rule: a message is visible if it passes Net and RX/TX, is not hidden, and either nothing limits the list or it matches at least one typed entry or shown-only chip.
- The filter only affects the view. All frames reach the app, so clearing it restores every row with correct counts, and recordings, exports and plots stay complete.
- A right-click choice is stored as net, ID and standard/extended. Standard and extended messages with the same number become separate rows; today they merge.
- The filter is saved in the project and works with nothing connected. Clearing messages does not clear the filter. Deleting a net removes its entries and resets the Net choice to All if it pointed there.
- The old backend filter is removed.

### Old filter rules

Old files never saved AND or OR. ID rules become entries in the bar, and a direction rule becomes RX, TX or Both. Data length, extended and remote-frame rules have no replacement in the new bar (my call). Opening a file that used them says so. The README's claim of data-pattern filtering is corrected.

## How the code should be split

- Backend: a project module (format, migration, paths, atomic save), an adapter-matching module with no hardware calls, a setup module, an update module, and the go-offline routine.
- Frontend: one pure filter function used by both lists, project state separate from live CAN state, and nothing important running only while a panel is on screen.
- One project-open operation at a time. At launch, start listening for hardware changes before opening the project.
- Cmd+Q on Mac needs a custom menu to run the unsaved-changes check. It must keep the standard Edit items or copy and paste break. Quitting from the Dock or logging out may skip the check; the recovery copy covers it.

## Testing

**Automated:** project round trip, 1.0 and 2.0 migration, newer versions, damaged files, missing and moved symbol files; every matching rule and conflict; filter parsing and matching; go-offline leaves no job or loop running; the update file check; every setup state from faked driver and adapter results; damaged driver package, wrong signer, cancelled download. CI also builds the bundles on pull requests. A frontend test runner is added, since there is none today. Tests also cover sending with no net, crash and update recovery, and two projects opened in quick succession.

**By hand, before 0.4, setup:**

- Mac: a computer that never had the driver, using bootCAN downloaded through a browser, on macOS 15 or later and on one of 12 to 14 if available.
- Windows: adapter plugged in before and after installing, permission declined, a non-administrator account, an older driver, PCANBasic missing, and rerunning the same version.
- Both: finishing setup without restarting bootCAN, and 0.13.1 with a real PCAN-USB FD.

**By hand, before 0.4, updates:** a real old-to-new update on Mac and on Windows (both installers), using a test endpoint, including a cancelled Windows installer. Confirm that the app launches afterwards, PCAN still loads, and what warnings appear.

**By hand, before 0.5, with a PCAN-USB FD:** auto-connect at launch, unplug and replug, Mac sleep and wake, opening another project while transmitting, and starting with no dongle. Repeat the basics on Windows, where PCAN is still untested. With two dongles if available: unplug one while both nets are online, and sleep and wake. Also try with PCAN-View holding the dongle, and filter a large loaded trace.

**Unknown until tested:** how macOS treats an unsigned app replacing itself, whether Windows security tools interfere, whether an unplugged dongle is reported quickly on Mac, whether a dongle reports the same device ID on Mac and Windows, whether PEAK's installer can safely be rerun, and whether it ever needs a restart on a clean PC.

## Order of work

1. Fix the driver links and release 0.3.5 with the dongle fix.
2. 0.4.0: Tauri upgrade, driver loading and checks, first-launch setup, go-offline routine and safety fixes, updater, release pipeline, setup and update tests.
3. 0.5: project format and module, project menu and unsaved changes, adapter matching and auto-connect, filters, hardware tests.
4. Release 0.5 and confirm 0.4 updates to it.
