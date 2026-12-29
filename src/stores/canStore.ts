import { create } from "zustand";
import { useShallow } from "zustand/react/shallow";
import { invoke } from "@tauri-apps/api/core";
import { listen, UnlistenFn } from "@tauri-apps/api/event";
import type {
  BusStats,
  CanFrame,
  ConnectionStatus,
  DecodedSignal,
  InterfaceInfo,
  MonitorEntry,
  MonitorSort,
  Net,
  PlotDataPoint,
  PlotSignal,
  TransmitRow,
} from "../types/can";
import type { ProjectFile, ProjectNet, ProjectTransmitRow } from "../types/project";

export type {
  BusStats,
  CanFrame,
  ConnectionStatus,
  InterfaceInfo,
  MonitorEntry,
  Net,
  PlotDataPoint,
  PlotSignal,
  TransmitRow,
} from "../types/can";

/** Message shown under the toolbar until dismissed. */
export interface Notice {
  kind: "error" | "info";
  text: string;
  /** Adds a button that opens the setup screen. */
  action?: "checkSetup";
  /** About bootCAN or this computer, so opening a project doesn't clear it. */
  appWide?: boolean;
  /** The net whose symbol file couldn't be loaded. */
  symbolNetId?: string;
  /** The row whose cyclic message couldn't be sent. */
  unsentRowId?: string;
  /** That row's job. The notice goes when the row no longer runs it. */
  unsentJobId?: string;
  /** The separate notices shown together in this one; see `combineNotices`. */
  parts?: Notice[];
}

export interface CanState {
  notice: Notice | null;

  // Detected hardware / virtual interfaces (auto-updated on hot-plug)
  availableInterfaces: InterfaceInfo[];

  // Nets: named bus definitions, optionally bound to a detected device
  nets: Net[];
  activeNetId: string | null;

  // Filter rules (mirrors backend FilterSet per active net)
  filters: Array<{ type: string; [key: string]: any }>;
  /** Whether a message has to match all rules or any of them. */
  filterLogic: "and" | "or";

  // Message buffers
  traceMessages: CanFrame[];
  monitorMessages: Map<string, MonitorEntry>;
  maxMessages: number;
  isPaused: boolean;

  // Monitor list presentation
  monitorSort: MonitorSort;
  idFilter: string;
  expandedRows: Set<string>; // monitor keys with signal sub-rows expanded

  // Symbolic names: net id -> (message id -> name)
  messageNames: Map<string, Map<number, string>>;

  // Background trace. Recording continues while Overview or Plot is open.
  isRecording: boolean;
  /** Frames retained in the backend buffer (may exceed the on-screen window). */
  traceFrameCount: number;
  traceTruncated: boolean;
  /** Bumped on start/clear so stale UI batches are ignored. */
  traceEpoch: number;
  /** Next absolute frame index the on-screen list has consumed. */
  traceHighWater: number;
  /** "live" follows the background buffer; "file" is a loaded trace. */
  traceSource: "live" | "file";
  traceNotice: string | null;

  /** Where the user scrolled back to in the trace list. Null follows the newest. */
  traceScrollTop: number | null;
  exportFormat: "mcap" | "trc" | "csv";

  // Trace playback state
  playbackState: "stopped" | "playing" | "paused";
  playbackSpeed: number;
  loadedTraceFile: string | null;
  playbackFrameCount: number;

  // Bus statistics per net
  busStats: Map<string, BusStats>;

  // Transmit list (PCX7-style rows)
  transmitRows: TransmitRow[];
  selectedTransmitRowId: string | null;

  // View state
  viewMode: "trace" | "monitor";
  viewTab: "monitor" | "plot";

  // Plot state
  selectedPlotSignals: PlotSignal[];
  plotData: Map<string, PlotDataPoint[]>;
  isPlotPaused: boolean;
  plotTimeWindow: number; // seconds; -1 = all
  plotMaxDataPoints: number;

  // --- Actions ---
  initializeBackend: () => Promise<void>;
  setNotice: (notice: Notice | null) => void;

  // Messages
  clearMessages: () => Promise<void>;
  togglePause: () => void;
  setIdFilter: (filter: string) => void;
  setMonitorSort: (sort: MonitorSort) => void;
  toggleRowExpanded: (key: string) => void;
  setViewMode: (mode: "trace" | "monitor") => void;
  setViewTab: (tab: "monitor" | "plot") => void;

  // Recording
  toggleRecording: () => Promise<void>;
  stopRecording: () => Promise<void>;
  exportTrace: (filePath: string, format: "trc" | "mcap" | "csv") => Promise<number>;

  setExportFormat: (format: CanState["exportFormat"]) => void;
  setTraceScrollTop: (top: number | null) => void;

  // Trace playback
  loadTrace: (filePath: string) => Promise<number>;
  startPlayback: () => Promise<void>;
  stopPlayback: () => Promise<void>;
  pausePlayback: () => Promise<void>;
  resumePlayback: () => Promise<void>;
  setPlaybackSpeed: (speed: number) => Promise<void>;

  // Nets
  /** Adds a disconnected net and returns its id. */
  addNet: (init?: { assignedDeviceId?: string; bitrate?: number }) => string;
  removeNet: (id: string) => Promise<void>;
  updateNet: (id: string, updates: Partial<Omit<Net, "id" | "connectionStatus">>) => void;
  setActiveNet: (id: string) => void;
  connectNet: (id: string) => Promise<void>;
  disconnectNet: (id: string) => Promise<void>;
  /** Throws if the file can't be used; `attachSymbolFile` shows a notice instead. */
  loadSymbolFile: (netId: string, filePath: string) => Promise<void>;
  /**
   * Lets the user choose a file, null for none. Does nothing if another
   * project was opened meanwhile.
   */
  attachSymbolFile: (netId: string, chooseFile: () => Promise<string | null>) => Promise<void>;
  removeSymbolFile: (netId: string) => void;

  // Transmit
  sendFrame: (frame: {
    id: number;
    isExtended: boolean;
    isRemote: boolean;
    dlc: number;
    data: number[];
    channel: string;
  }) => Promise<void>;
  addTransmitRow: (row: Omit<TransmitRow, "id" | "count" | "manualCount" | "paused" | "backendJobId">) => string;
  updateTransmitRow: (id: string, updates: Partial<Omit<TransmitRow, "id">>) => Promise<void>;
  removeTransmitRow: (id: string) => Promise<void>;
  toggleTransmitRowPaused: (id: string) => Promise<void>;
  sendTransmitRowOnce: (id: string) => Promise<void>;
  setSelectedTransmitRow: (id: string | null) => void;

  // Filters
  setFilters: (filters: Array<{ type: string; [key: string]: any }>) => void;
  setFilterLogic: (logic: "and" | "or") => void;
  /** Sends the filters to every net. */
  applyFilters: () => void;

  // Project
  saveProject: (filePath: string) => Promise<void>;
  loadProject: (filePath: string) => Promise<void>;

  // Plot
  addPlotSignal: (signal: PlotSignal) => void;
  removePlotSignal: (signal: PlotSignal) => void;
  clearPlotData: () => void;
  togglePlotPause: () => void;
  setPlotTimeWindow: (window: number) => void;
  setPlotData: (data: Map<string, PlotDataPoint[]>) => void;
}

/** The event listeners and the timer that keep the store up to date. */
interface BackendLink {
  /** Set once this link is cleaned up, which can be before it is complete. */
  closed: boolean;
  unlisten: UnlistenFn[];
  timer?: ReturnType<typeof setInterval>;
}
let backendLink: BackendLink | null = null;

/** Rows whose cyclic job is being started, so a second click can't start another. */
const startingRowIds = new Set<string>();
/** Jobs that ended while a start was still waiting for its answer. */
const endedJobIds = new Set<string>();
/** Why jobs couldn't send while a start was still waiting for its answer. */
const earlySendFailures = new Map<string, string>();

/** Number of the latest project open that was asked for. */
let latestOpen = 0;
/** Number of the open that may replace the session; older ones stop. */
let currentOpen = 0;
/** Number of the open whose project is shown. */
let shownOpen = 0;
/**
 * Failed attaches that a waiting open is about to make irrelevant. They are
 * only shown if that open fails and the session stays.
 */
let heldFailures: Notice[] = [];
/** Resolves when every earlier turn is over; see `takeSessionTurn`. */
let sessionFree: Promise<void> = Promise.resolve();

/**
 * Queue for changing the session's nets and symbols, one at a time. Without
 * it, a symbol file still loading could reach the backend after a newer
 * project's reset. Wait for `ready`, and always call `release` at the end.
 */
function takeSessionTurn(): { ready: Promise<void>; release: () => void } {
  const ready = sessionFree;
  let release!: () => void;
  sessionFree = new Promise((resolve) => (release = resolve));
  return { ready, release };
}

export const TRACE_WINDOW = 20_000;

export interface TraceStatus {
  recording: boolean;
  frameCount: number;
  truncated: boolean;
  epoch: number;
}

export interface TraceWindow {
  recording: boolean;
  frameCount: number;
  truncated: boolean;
  epoch: number;
  frames: CanFrame[];
}

interface TraceUiBatch {
  epoch: number;
  startIndex: number;
  frames: CanFrame[];
}

/** Bus numbers written into PEAK TRC files and used again when those files are loaded. */
export function traceBuses(nets: Net[]): { channelId: string; name: string; bus: number }[] {
  const used = new Set<number>();
  return nets.map((net, index) => {
    const match = net.name.match(/\d+/);
    let bus = match ? parseInt(match[0], 10) : index + 1;
    if (!Number.isFinite(bus) || bus < 1 || bus > 255) bus = index + 1 || 1;
    while (used.has(bus)) bus = bus >= 255 ? 1 : bus + 1;
    used.add(bus);
    return { channelId: net.id, name: net.name, bus };
  });
}

function rowToFramePayload(row: TransmitRow) {
  return {
    id: row.canId,
    isExtended: row.isExtended,
    isRemote: row.isRemote,
    dlc: row.dlc,
    data: row.data.slice(0, row.dlc),
    channel: row.netId ?? undefined,
  };
}

export function errorText(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

function symbolFileFailure(net: Net, filePath: string, error: unknown): Notice {
  const fileName = filePath.split(/[\\/]/).pop();
  return {
    kind: "error",
    symbolNetId: net.id,
    text: `Couldn't load symbol file ${fileName} for ${net.name}: ${errorText(error)}`,
  };
}

/** The separate notices shown in one. */
function noticeParts(notice: Notice | null): Notice[] {
  return notice ? (notice.parts ?? [notice]) : [];
}

/** Shows notices together, in this order. Each can still be removed alone. */
function combineNotices(notices: Notice[]): Notice | null {
  const parts = notices.flatMap(noticeParts);
  if (parts.length <= 1) return parts[0] ?? null;
  return {
    kind: parts.some((p) => p.kind === "error") ? "error" : "info",
    text: parts.map((p) => p.text).join("\n"),
    action: parts.find((p) => p.action)?.action,
    parts,
  };
}

/** Adds to what is shown now, below it. */
export function addNotice(added: Notice) {
  const { notice, setNotice } = useCanStore.getState();
  setNotice(combineNotices([...noticeParts(notice), added]));
}

/** Removes the matching parts of what is shown now and keeps the others. */
export function removeNotices(matches: (part: Notice) => boolean) {
  const { notice, setNotice } = useCanStore.getState();
  const parts = noticeParts(notice);
  const kept = parts.filter((part) => !matches(part));
  if (kept.length < parts.length) setNotice(combineNotices(kept));
}

/** The parts of the notice that are not about the project. */
const appWideParts = (notice: Notice | null) => noticeParts(notice).filter((p) => p.appWide);

/**
 * The parts that stay true whatever happens to a project or symbol file: also
 * those about messages that still can't be sent.
 */
const lastingParts = (notice: Notice | null) =>
  noticeParts(notice).filter((p) => p.appWide || p.unsentRowId);

/**
 * Says why a project didn't open. The session stays, and with it what is
 * wrong with its messages and symbols.
 */
function showOpenFailure(text: string, held: Notice[] = []) {
  const { notice, setNotice } = useCanStore.getState();
  const older = noticeParts(notice).filter(
    (p) => p.symbolNetId && !held.some((h) => h.symbolNetId === p.symbolNetId)
  );
  setNotice(combineNotices([...lastingParts(notice), { kind: "error", text }, ...older, ...held]));
}

/** The form in which the backend reads a filter rule, or null if it has none. */
function backendFilterRule(f: CanState["filters"][number]) {
  switch (f.type) {
    case "idRange":
      return { IdRange: { min: f.idMin || 0, max: f.idMax ?? 0x7ff } };
    case "idExact":
      return { IdExact: f.idExact || 0 };
    case "dlcRange":
      return { DlcRange: { min: f.dlcMin || 0, max: f.dlcMax ?? 8 } };
    case "direction":
      return { Direction: { rx: f.rx || false, tx: f.tx || false } };
    case "extendedId":
      return { ExtendedId: f.extended || false };
    case "remoteFrame":
      return { RemoteFrame: f.remote || false };
    default:
      return null;
  }
}

/** Drop a notice about a failure that has since been put right. */
function dropNotice(prefix: string) {
  removeNotices((part) => part.text.startsWith(prefix));
}

/** Names the row whose running job couldn't send. The job goes on trying. */
function showSendFailure(row: TransmitRow, jobId: string, error: string) {
  removeNotices((part) => part.unsentRowId === row.id);
  addNotice({
    kind: "error",
    text: `Couldn't send the cyclic message ${row.name}: ${error}`,
    unsentRowId: row.id,
    unsentJobId: jobId,
  });
}

/** Whether the notice is about a job that its row no longer runs. */
const isSettled = (part: Notice, rows: TransmitRow[]) =>
  part.unsentRowId !== undefined &&
  !rows.some((r) => r.id === part.unsentRowId && r.backendJobId === part.unsentJobId);

async function stopJob(jobId: string) {
  try {
    await invoke("stop_periodic_transmit", { jobId });
  } catch (e) {
    console.error("Failed to stop periodic transmit:", e);
  }
}

/**
 * Pause a running row and wait for its job to stop. The row is marked paused
 * at once, so an edit under way does not restart it.
 */
async function pauseRow(id: string, jobId: string) {
  const update = (changes: Partial<TransmitRow>) =>
    useCanStore.setState((s) => ({
      transmitRows: s.transmitRows.map((r) =>
        r.id === id && r.backendJobId === jobId ? { ...r, ...changes } : r
      ),
    }));
  update({ paused: true });
  await stopJob(jobId);
  update({ backendJobId: undefined });
}

/** Start a paused row's cyclic job. Needs a connected net. */
async function startRowJob(id: string) {
  const { transmitRows, nets } = useCanStore.getState();
  const row = transmitRows.find((r) => r.id === id);
  if (!row || row.backendJobId || row.cycleMs <= 0 || startingRowIds.has(id)) return;
  if (nets.find((n) => n.id === row.netId)?.connectionStatus !== "connected") {
    console.warn("Cannot start cyclic transmit: net not connected");
    return;
  }
  const failure = `Couldn't start ${row.name}: `;

  const request = { frame: rowToFramePayload(row), intervalMs: row.cycleMs };
  startingRowIds.add(id);
  try {
    const jobId = await invoke<string>("start_periodic_transmit", request);
    if (endedJobIds.has(jobId)) return;

    // Never leave a job running that the list doesn't show exactly as it is.
    const now = useCanStore.getState().transmitRows.find((r) => r.id === id);
    const unchanged =
      now &&
      JSON.stringify({ frame: rowToFramePayload(now), intervalMs: now.cycleMs }) ===
        JSON.stringify(request);
    if (!unchanged) {
      await stopJob(jobId);
      return;
    }
    useCanStore.setState((s) => ({
      transmitRows: s.transmitRows.map((r) =>
        r.id === id ? { ...r, paused: false, backendJobId: jobId } : r
      ),
    }));
    dropNotice(failure);
    const sendError = earlySendFailures.get(jobId);
    if (sendError !== undefined) showSendFailure(now, jobId, sendError);
  } catch (e) {
    console.error("Failed to start periodic transmit:", e);
    useCanStore.getState().setNotice({ kind: "error", text: failure + errorText(e) });
  } finally {
    startingRowIds.delete(id);
    if (startingRowIds.size === 0) {
      endedJobIds.clear();
      earlySendFailures.clear();
    }
  }
}

/** Shows a recording that an earlier page started, which goes on without it. */
async function showBackendTrace(link: BackendLink) {
  const { traceEpoch } = useCanStore.getState();
  try {
    const window = await invoke<TraceWindow>("get_trace_window", { limit: TRACE_WINDOW });
    useCanStore.setState((s) => {
      // Not if the user started or cleared a recording meanwhile
      if (link.closed || s.traceEpoch !== traceEpoch) return s;
      return {
        isRecording: window.recording,
        traceEpoch: window.epoch,
        traceMessages: window.frames,
        traceHighWater: window.frameCount,
        traceFrameCount: window.frameCount,
        traceTruncated: window.truncated,
      };
    });
  } catch (error) {
    console.error("Failed to read the trace:", error);
  }
}

export const useCanStore = create<CanState>((set, get) => ({
  notice: null,
  availableInterfaces: [],
  nets: [],
  activeNetId: null,
  filters: [],
  filterLogic: "and",
  traceMessages: [],
  monitorMessages: new Map<string, MonitorEntry>(),
  maxMessages: TRACE_WINDOW,
  isPaused: false,
  monitorSort: { key: "id", dir: "asc" },
  idFilter: "",
  expandedRows: new Set<string>(),
  messageNames: new Map<string, Map<number, string>>(),
  isRecording: false,
  traceFrameCount: 0,
  traceTruncated: false,
  traceEpoch: 0,
  traceHighWater: 0,
  traceSource: "live",
  traceNotice: null,
  traceScrollTop: null,
  exportFormat: "mcap",
  playbackState: "stopped",
  playbackSpeed: 1.0,
  loadedTraceFile: null,
  playbackFrameCount: 0,
  busStats: new Map<string, BusStats>(),
  transmitRows: [],
  selectedTransmitRowId: null,
  viewMode: "monitor",
  viewTab: "monitor",
  selectedPlotSignals: [],
  plotData: new Map<string, PlotDataPoint[]>(),
  isPlotPaused: false,
  plotTimeWindow: -1,
  plotMaxDataPoints: 5000,

  initializeBackend: async () => {
    // Prevent duplicate initialization (React StrictMode calls effects twice)
    if (backendLink) return;
    const link: BackendLink = { closed: false, unlisten: [] };
    backendLink = link;

    // Cleanup can happen during any wait below. Nothing may be left behind.
    const subscribe = async <T>(name: string, handler: (event: { payload: T }) => void) => {
      if (link.closed) return;
      const unlisten = await listen<T>(name, handler);
      if (link.closed) unlisten();
      else link.unlisten.push(unlisten);
    };

    try {
      // An earlier page may have left nets connected and messages running,
      // which this page knows nothing about. Before anything else, stop them.
      await invoke("go_offline");

      // Hot-plug: the backend re-enumerates every 2s and emits on changes
      let interfacesChanged = false;
      await subscribe<InterfaceInfo[]>("interfaces-changed", (event) => {
        interfacesChanged = true;
        set({ availableInterfaces: event.payload });
      });

      // A connected channel died (e.g. device unplugged)
      await subscribe<{ channelId: string; error: string }>(
        "channel-error",
        (event) => {
          const { channelId, error } = event.payload;
          console.warn(`Net ${channelId} failed: ${error}`);
          const net = get().nets.find((n) => n.id === channelId);
          if (!net) return;
          set((s) => ({
            nets: s.nets.map((n) =>
              n.id === channelId ? { ...n, connectionStatus: "error" } : n
            ),
            notice: { kind: "error", text: `${net.name} was disconnected: ${error}` },
          }));
        }
      );

      // Cyclic jobs stopped by the backend: net disconnected, device lost, or
      // going offline. They never resume by themselves.
      await subscribe<{ jobIds: string[] }>("periodic-jobs-ended", (event) => {
        const ended = new Set(event.payload.jobIds);
        if (startingRowIds.size > 0) ended.forEach((jobId) => endedJobIds.add(jobId));
        set((s) => ({
          transmitRows: s.transmitRows.map((r) =>
            r.backendJobId && ended.has(r.backendJobId)
              ? { ...r, paused: true, backendJobId: undefined }
              : r
          ),
        }));
      });

      // The driver doesn't accept a cyclic message. Its job goes on trying.
      await subscribe<{ jobId: string; error: string }>("periodic-send-failed", (event) => {
        const { jobId, error } = event.payload;
        const row = get().transmitRows.find((r) => r.backendJobId === jobId);
        if (row) showSendFailure(row, jobId, error);
        // Maybe the start of this job hasn't been answered yet.
        else if (startingRowIds.size > 0) earlySendFailures.set(jobId, error);
      });

      // Everything was stopped, for an update or another project. Nothing
      // connects again by itself.
      await subscribe<null>("went-offline", () => {
        set((s) => ({
          nets: s.nets.map((n) => ({ ...n, connectionStatus: "disconnected" })),
          playbackState: "stopped",
        }));
      });

      // Batched frame delivery (~30 Hz): one store update per batch
      await subscribe<CanFrame[]>("can-message-batch", (event) => {
        const state = get();
        if (state.isPaused) return;
        const frames = event.payload;
        if (frames.length === 0) return;

        const isTracePlayback =
          state.loadedTraceFile !== null &&
          (state.playbackState === "playing" || state.playbackState === "paused");
        const now = performance.now();

        set((s) => {
          let newMonitor = s.monitorMessages;
          if (!isTracePlayback) {
            newMonitor = new Map(s.monitorMessages);
            for (const frame of frames) {
              const key = `${frame.channel}-${frame.id}-${frame.direction}`;
              const existing = newMonitor.get(key);
              if (existing) {
                const dtMs = (frame.timestamp - existing.lastTimestamp) * 1000;
                // EMA smoothing so the display doesn't flicker
                const cycleTime =
                  existing.cycleTime > 0 && dtMs > 0
                    ? existing.cycleTime * 0.8 + dtMs * 0.2
                    : dtMs > 0
                      ? dtMs
                      : existing.cycleTime;
                const changedAt = existing.changedAt.slice();
                const prevData = existing.frame.data;
                for (let i = 0; i < frame.data.length; i++) {
                  if (prevData[i] !== frame.data[i]) changedAt[i] = now;
                }
                newMonitor.set(key, {
                  frame,
                  count: existing.count + 1,
                  cycleTime,
                  lastTimestamp: frame.timestamp,
                  changedAt,
                });
              } else {
                newMonitor.set(key, {
                  frame,
                  count: 1,
                  cycleTime: 0,
                  lastTimestamp: frame.timestamp,
                  changedAt: new Array(8).fill(0),
                });
              }
            }
          }

          return { monitorMessages: newMonitor };
        });

        // Plot decoding: one batched invoke per flush
        const st = get();
        if (!st.isPlotPaused && st.selectedPlotSignals.length > 0 && !isTracePlayback) {
          const wanted = new Set(
            st.selectedPlotSignals.map((sig) => `${sig.channelId}-${sig.messageId}`)
          );
          const matchingFrames = frames.filter((f) => wanted.has(`${f.channel}-${f.id}`));
          if (matchingFrames.length > 0) {
            const requests = matchingFrames.map((f) => ({
              channelId: f.channel,
              messageId: f.id,
              data: f.data,
            }));
            invoke<DecodedSignal[][]>("decode_messages_batch", { requests })
              .then((results) => {
                set((s) => {
                  const newPlotData = new Map(s.plotData);
                  const timeWindow = s.plotTimeWindow;
                  const maxPoints = s.plotMaxDataPoints;
                  results.forEach((decoded, i) => {
                    const frame = matchingFrames[i];
                    for (const sig of s.selectedPlotSignals) {
                      if (sig.channelId !== frame.channel || sig.messageId !== frame.id) continue;
                      const d = decoded.find((x) => x.name === sig.signalName);
                      if (!d) continue;
                      const key = `${sig.channelId}-${sig.messageId}-${sig.signalName}`;
                      let points = newPlotData.get(key) ?? [];
                      points = [...points, { time: frame.timestamp, value: d.physicalValue }];
                      if (timeWindow > 0) {
                        const cutoff = frame.timestamp - timeWindow;
                        points = points.filter((pt) => pt.time >= cutoff);
                      }
                      if (points.length > maxPoints) points = points.slice(-maxPoints);
                      newPlotData.set(key, points);
                    }
                  });
                  return { plotData: newPlotData };
                });
              })
              .catch(() => {
                // Decoding failed (no symbol file?) — skip silently
              });
          }
        }
      });

      // Background trace tail. Independent of the receive-list filter and of
      // which window is open.
      await subscribe<TraceUiBatch>("trace-frame-batch", (event) => {
        const { epoch, startIndex, frames } = event.payload;
        if (frames.length === 0) return;
        const state = get();
        if (state.isPaused || state.traceSource !== "live" || epoch !== state.traceEpoch) return;
        set((s) => {
          if (s.isPaused || s.traceSource !== "live" || epoch !== s.traceEpoch) return s;
          const end = startIndex + frames.length;
          if (startIndex > s.traceHighWater) {
            return {
              traceMessages: frames.slice(-s.maxMessages),
              traceHighWater: end,
            };
          }
          const skip = Math.max(0, s.traceHighWater - startIndex);
          if (skip >= frames.length) return s;
          return {
            traceMessages: [...s.traceMessages, ...frames.slice(skip)].slice(-s.maxMessages),
            traceHighWater: end,
          };
        });
      });

      // Per-net bus statistics
      await subscribe<BusStats & { channelId: string }>("bus-stats", (event) => {
        const { channelId, ...stats } = event.payload;
        set((s) => {
          const newStats = new Map(s.busStats);
          newStats.set(channelId, stats);
          return { busStats: newStats };
        });
      });

      // Poll cyclic transmit counts and the background trace size.
      if (link.closed) return;
      link.timer = setInterval(async () => {
        const rows = get().transmitRows;
        if (rows.some((r) => r.backendJobId)) {
          try {
            const counts = await invoke<Record<string, u64Number>>("get_periodic_tx_counts");
            set((s) => ({
              transmitRows: s.transmitRows.map((r) =>
                r.backendJobId && counts[r.backendJobId] !== undefined
                  ? { ...r, count: r.manualCount + counts[r.backendJobId] }
                  : r
              ),
            }));
          } catch {
            // ignore
          }
        }
        try {
          const status = await invoke<TraceStatus>("get_trace_status");
          set({
            traceFrameCount: status.frameCount,
            traceTruncated: status.truncated,
          });
        } catch {
          // ignore
        }
      }, 500);

      // Without waiting: a slow driver must not hold up the listeners.
      invoke<InterfaceInfo[]>("get_interfaces")
        .then((interfaces) => {
          // An event that came first is newer.
          if (!link.closed && !interfacesChanged) set({ availableInterfaces: interfaces });
        })
        .catch((error) => console.error("Failed to list the interfaces:", error));
      await showBackendTrace(link);
    } catch (error) {
      console.error("Failed to initialize backend:", error);
      if (link.closed) return;
      cleanupCanStore(); // Allow retry on error
      get().setNotice({
        kind: "error",
        appWide: true,
        text: `bootCAN couldn't start properly. Close it and open it again. ${errorText(error)}`,
      });
    }
  },

  setNotice: (notice) => set({ notice }),

  clearMessages: async () => {
    if (get().playbackState !== "stopped") {
      await invoke("stop_playback");
    }
    const status = await invoke<TraceStatus>("clear_trace");
    set({
      traceMessages: [],
      traceScrollTop: null,
      monitorMessages: new Map<string, MonitorEntry>(),
      expandedRows: new Set<string>(),
      traceEpoch: status.epoch,
      traceHighWater: 0,
      traceFrameCount: 0,
      traceTruncated: false,
      traceSource: "live",
      loadedTraceFile: null,
      playbackFrameCount: 0,
      playbackState: "stopped",
      traceNotice: null,
    });
  },

  togglePause: () => {
    const next = !get().isPaused;
    set({ isPaused: next });
    if (!next && get().traceSource === "live") {
      invoke<TraceWindow>("get_trace_window", { limit: TRACE_WINDOW })
        .then((window) => {
          set((s) => {
            if (s.traceSource !== "live" || window.epoch !== s.traceEpoch) return s;
            return {
              traceMessages: window.frames,
              traceHighWater: window.frameCount,
              traceFrameCount: window.frameCount,
              traceTruncated: window.truncated,
            };
          });
        })
        .catch(() => {
          // The live batches will keep filling the window.
        });
    }
  },
  setIdFilter: (filter: string) => set({ idFilter: filter }),
  setMonitorSort: (sort) => set({ monitorSort: sort }),
  toggleRowExpanded: (key: string) =>
    set((s) => {
      const next = new Set(s.expandedRows);
      if (next.has(key)) next.delete(key);
      else next.add(key);
      return { expandedRows: next };
    }),
  setViewMode: (mode) => set({ viewMode: mode }),
  setViewTab: (tab) => set({ viewTab: tab }),

  toggleRecording: async () => {
    if (get().isRecording) {
      await get().stopRecording();
      return;
    }
    if (get().playbackState !== "stopped") {
      await invoke("stop_playback");
      set({ playbackState: "stopped" });
    }
    let status: TraceStatus;
    try {
      status = await invoke<TraceStatus>("start_trace");
    } catch (error) {
      get().setNotice({ kind: "error", text: errorText(error) });
      return;
    }
    set({
      isRecording: true,
      traceEpoch: status.epoch,
      traceMessages: [],
      traceScrollTop: null,
      traceHighWater: 0,
      traceFrameCount: 0,
      traceTruncated: false,
      traceSource: "live",
      loadedTraceFile: null,
      playbackFrameCount: 0,
      playbackState: "stopped",
      traceNotice: null,
    });
  },

  stopRecording: async () => {
    await invoke("stop_trace");
    const window = await invoke<TraceWindow>("get_trace_window", { limit: TRACE_WINDOW });
    set({
      isRecording: false,
      traceSource: "live",
      traceEpoch: window.epoch,
      traceMessages: window.frames,
      traceHighWater: window.frameCount,
      traceFrameCount: window.frameCount,
      traceTruncated: window.truncated,
    });
  },

  exportTrace: async (filePath, format) => {
    const source =
      get().isRecording || get().traceFrameCount > 0 ? "buffer" : "playback";
    try {
      const count = await invoke<number>("export_trace", {
        filePath,
        format,
        buses: traceBuses(get().nets),
        source,
      });
      set({ traceNotice: `Exported ${count.toLocaleString()} frames` });
      return count;
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error);
      set({ traceNotice: message });
      throw error;
    }
  },

  setExportFormat: (exportFormat) => set({ exportFormat }),
  setTraceScrollTop: (traceScrollTop) => set({ traceScrollTop }),

  loadTrace: async (filePath: string) => {
    const state = get();
    // Map TRC bus numbers the same way export writes them.
    const busToChannelNameMap: Record<string, string> = {};
    const channelNameToIdMap: Record<string, string> = {};
    for (const bus of traceBuses(state.nets)) {
      channelNameToIdMap[bus.name] = bus.channelId;
      busToChannelNameMap[bus.bus.toString()] = bus.name;
    }

    const count = await invoke<number>("load_trace", {
      filePath,
      busToChannelMap:
        Object.keys(busToChannelNameMap).length > 0 ? busToChannelNameMap : undefined,
      channelNameToIdMap:
        Object.keys(channelNameToIdMap).length > 0 ? channelNameToIdMap : undefined,
    });

    const allFrames = await invoke<CanFrame[]>("get_trace_frames");
    const firstTimestamp = allFrames.length > 0 ? allFrames[0].timestamp : 0;
    const traceFrames = allFrames.map((frame) => ({
      ...frame,
      timestamp: frame.timestamp - firstTimestamp,
    }));

    set({
      loadedTraceFile: filePath,
      playbackFrameCount: count,
      traceMessages: traceFrames,
      traceScrollTop: null,
      traceSource: "file",
    });
    return count;
  },

  startPlayback: async () => {
    await invoke("start_playback");
    set({ playbackState: "playing" });
  },

  stopPlayback: async () => {
    await invoke("stop_playback");
    set({ playbackState: "stopped" });
  },

  pausePlayback: async () => {
    await invoke("pause_playback");
    set({ playbackState: "paused" });
  },

  resumePlayback: async () => {
    await invoke("resume_playback");
    set({ playbackState: "playing" });
  },

  setPlaybackSpeed: async (speed: number) => {
    await invoke("set_playback_speed", { speed });
    set({ playbackSpeed: speed });
  },

  // --- Nets ---

  addNet: (init) => {
    const id = `net_${Date.now()}`;
    set((s) => ({
      nets: [
        ...s.nets,
        {
          id,
          name: `Net ${s.nets.length + 1}`,
          bitrate: init?.bitrate ?? 500000,
          assignedDeviceId: init?.assignedDeviceId ?? null,
          symbolFilePath: null,
          connectionStatus: "disconnected",
        },
      ],
      activeNetId: s.activeNetId ?? id,
    }));
    return id;
  },

  removeNet: async (id: string) => {
    // Whatever the status shown, the backend may be connected or connecting.
    await get().disconnectNet(id);
    set((s) => {
      const nets = s.nets.filter((n) => n.id !== id);
      return {
        nets,
        activeNetId:
          s.activeNetId === id ? (nets.length > 0 ? nets[0].id : null) : s.activeNetId,
        // Its messages stay in the list, without a net and stopped.
        transmitRows: s.transmitRows.map((r) =>
          r.netId === id ? { ...r, netId: null, paused: true, backendJobId: undefined } : r
        ),
      };
    });
  },

  updateNet: (id, updates) =>
    set((s) => ({
      nets: s.nets.map((n) => (n.id === id ? { ...n, ...updates } : n)),
    })),

  setActiveNet: (id: string) => set({ activeNetId: id }),

  connectNet: async (id: string) => {
    const net = get().nets.find((n) => n.id === id);
    if (!net || !net.assignedDeviceId) return;
    if (net.connectionStatus === "connecting" || net.connectionStatus === "connected") return;

    set((s) => ({
      nets: s.nets.map((n) => (n.id === id ? { ...n, connectionStatus: "connecting" } : n)),
    }));

    const failure = `Couldn't connect ${net.name}: `;
    try {
      await invoke("connect_channel", {
        channelId: id,
        interfaceId: net.assignedDeviceId,
        bitrate: net.bitrate,
      });
      const status = get().nets.find((n) => n.id === id)?.connectionStatus;
      if (status === undefined || status === "disconnected") {
        // Removed or disconnected while connecting
        await get().disconnectNet(id);
        return;
      }
      set((s) => ({
        nets: s.nets.map((n) =>
          n.id === id && n.connectionStatus === "connecting"
            ? { ...n, connectionStatus: "connected" }
            : n
        ),
      }));
      dropNotice(failure);
    } catch (error) {
      console.error("Failed to connect net:", error);
      set((s) => {
        // Say nothing about a net removed or disconnected in the meantime.
        if (s.nets.find((n) => n.id === id)?.connectionStatus !== "connecting") return s;
        return {
          nets: s.nets.map((n) => (n.id === id ? { ...n, connectionStatus: "error" } : n)),
          notice: { kind: "error", text: failure + errorText(error) },
        };
      });
    }
  },

  disconnectNet: async (id: string) => {
    const name = get().nets.find((n) => n.id === id)?.name ?? "the net";
    try {
      await invoke("disconnect_channel", { channelId: id });
    } catch (error) {
      console.error("Failed to disconnect net:", error);
      get().setNotice({
        kind: "error",
        text: `Couldn't disconnect ${name} cleanly: ${errorText(error)}`,
      });
    }
    set((s) => ({
      nets: s.nets.map((n) => (n.id === id ? { ...n, connectionStatus: "disconnected" } : n)),
    }));
  },

  loadSymbolFile: async (netId: string, filePath: string) => {
    await invoke("load_dbc", { channelId: netId, filePath });
    const names = await invoke<Record<string, string>>("get_message_names", {
      channelId: netId,
    });
    set((s) => {
      const nameMap = new Map<number, string>();
      for (const [idStr, name] of Object.entries(names)) {
        nameMap.set(Number(idStr), name);
      }
      const newNames = new Map(s.messageNames);
      newNames.set(netId, nameMap);
      return {
        messageNames: newNames,
        nets: s.nets.map((n) =>
          n.id === netId ? { ...n, symbolFilePath: filePath, symbolsMissing: undefined } : n
        ),
      };
    });
  },

  attachSymbolFile: async (netId, chooseFile) => {
    // Before choosing, which can take long enough to open another project.
    const shown = shownOpen;
    const filePath = await chooseFile();
    if (filePath === null) return;
    const current = currentOpen;
    const turn = takeSessionTurn();
    try {
      await turn.ready;
      // The net may be gone by now. A new project can use the same id.
      const net = get().nets.find((n) => n.id === netId);
      if (!net || shown !== shownOpen) return;

      const isOther = (f: Notice) => f.symbolNetId !== netId;
      try {
        await get().loadSymbolFile(netId, filePath);
      } catch (error) {
        const failure = symbolFileFailure(net, filePath, error);
        if (current === currentOpen) {
          get().setNotice(combineNotices([...lastingParts(get().notice), failure]));
        }
        // A newer project is waiting to replace this session.
        else heldFailures = [...heldFailures.filter(isOther), failure];
        return;
      }
      heldFailures = heldFailures.filter(isOther);
      removeNotices((part) => !isOther(part));
    } finally {
      turn.release();
    }
  },

  removeSymbolFile: (netId: string) =>
    set((s) => {
      const newNames = new Map(s.messageNames);
      newNames.delete(netId);
      return {
        messageNames: newNames,
        nets: s.nets.map((n) =>
          n.id === netId ? { ...n, symbolFilePath: null, symbolsMissing: undefined } : n
        ),
      };
    }),

  // --- Transmit ---

  sendFrame: async (frame) => {
    await invoke("send_message", { frame });
  },

  addTransmitRow: (row) => {
    const id = crypto.randomUUID();
    set((s) => ({
      transmitRows: [
        ...s.transmitRows,
        { ...row, id, paused: true, count: 0, manualCount: 0 },
      ],
      selectedTransmitRowId: id,
    }));
    return id;
  },

  updateTransmitRow: async (id, updates) => {
    const row = get().transmitRows.find((r) => r.id === id);
    if (!row) return;
    const merged = { ...row, ...updates };
    // Apply first: the row may change again while waiting for the backend.
    set((s) => ({
      transmitRows: s.transmitRows.map((r) => (r.id === id ? { ...r, ...updates } : r)),
    }));

    const jobId = row.backendJobId;
    if (!jobId) return;
    if (
      merged.cycleMs === row.cycleMs &&
      merged.netId === row.netId &&
      merged.cycleMs > 0
    ) {
      // Data-only edit: update the running job in place (no glitch)
      try {
        await invoke("update_periodic_transmit", { jobId, frame: rowToFramePayload(merged) });
      } catch (e) {
        console.error("Failed to update periodic transmit:", e);
      }
      return;
    }

    // Interval/target changes restart the job, if its net is connected
    await stopJob(jobId);
    const now = get().transmitRows.find((r) => r.id === id);
    // Deleted, ended or already restarted by another edit
    if (now?.backendJobId !== jobId) return;
    // Moved by another edit, which decides about the restart itself
    if (now.netId !== merged.netId) return;
    set((s) => ({
      transmitRows: s.transmitRows.map((r) =>
        r.id === id ? { ...r, paused: true, backendJobId: undefined } : r
      ),
    }));
    if (!now.paused) await startRowJob(id);
  },

  removeTransmitRow: async (id: string) => {
    const row = get().transmitRows.find((r) => r.id === id);
    if (row?.backendJobId) await pauseRow(id, row.backendJobId);
    set((s) => ({
      transmitRows: s.transmitRows.filter((r) => r.id !== id),
      selectedTransmitRowId: s.selectedTransmitRowId === id ? null : s.selectedTransmitRowId,
    }));
  },

  toggleTransmitRowPaused: async (id: string) => {
    const row = get().transmitRows.find((r) => r.id === id);
    if (!row || row.cycleMs <= 0) return;

    if (row.backendJobId) {
      await pauseRow(id, row.backendJobId);
    } else {
      await startRowJob(id);
    }
  },

  sendTransmitRowOnce: async (id: string) => {
    const row = get().transmitRows.find((r) => r.id === id);
    if (!row) return;
    const net = get().nets.find((n) => n.id === row.netId);
    if (!net || net.connectionStatus !== "connected") return;
    const failure = `Couldn't send ${row.name}: `;
    try {
      await invoke("send_message", { frame: rowToFramePayload(row) });
      set((s) => ({
        transmitRows: s.transmitRows.map((r) =>
          r.id === id
            ? { ...r, manualCount: r.manualCount + 1, count: r.count + 1 }
            : r
        ),
      }));
      dropNotice(failure);
    } catch (e) {
      console.error("Failed to send frame:", e);
      get().setNotice({ kind: "error", text: failure + errorText(e) });
    }
  },

  setSelectedTransmitRow: (id) => set({ selectedTransmitRowId: id }),

  setFilters: (filters) => set({ filters }),
  setFilterLogic: (filterLogic) => set({ filterLogic }),

  applyFilters: () => {
    const { nets, filters, filterLogic } = get();
    const filter = {
      rules: filters.map(backendFilterRule).filter((rule) => rule !== null),
      logic: filterLogic === "and" ? "And" : "Or",
    };
    for (const net of nets) {
      invoke("set_advanced_filter", { channelId: net.id, filter }).catch(() => {
        // Net not registered in the backend yet (never connected) — fine
      });
    }
  },

  // --- Project ---

  saveProject: async (filePath: string) => {
    const state = get();
    const nets: ProjectNet[] = state.nets.map((n) => ({
      id: n.id,
      name: n.name,
      bitrate: n.bitrate,
      assignedDeviceId: n.assignedDeviceId,
      symbolFilePath: n.symbolFilePath,
      comment: n.comment ?? null,
    }));
    const filters = state.filters.map((f) => ({ data: f }));
    const transmitRows: ProjectTransmitRow[] = state.transmitRows.map((r) => ({
      id: r.id,
      name: r.name,
      comment: r.comment,
      netId: r.netId,
      canId: r.canId,
      isExtended: r.isExtended,
      isRemote: r.isRemote,
      dlc: r.dlc,
      data: r.data,
      cycleMs: r.cycleMs,
      signalValues: r.signalValues ?? null,
    }));

    const failure = "Couldn't save the project: ";
    try {
      const { filterLogic } = state;
      await invoke("save_project", { filePath, nets, filters, filterLogic, transmitRows });
      dropNotice(failure);
    } catch (error) {
      get().setNotice({ kind: "error", text: failure + errorText(error) });
    }
  },

  loadProject: async (filePath: string) => {
    const opening = ++latestOpen;
    const failure = "Couldn't open the project: ";
    let project: ProjectFile;
    try {
      project = await invoke<ProjectFile>("load_project", { filePath });
    } catch (error) {
      if (opening === latestOpen) showOpenFailure(errorText(error));
      return;
    }
    if (opening !== latestOpen) return;

    let nets: Net[];
    let transmitRows: TransmitRow[];
    let filters: CanState["filters"];
    try {
      // Build everything before going offline, so a bad file changes nothing.
      nets = project.nets.map((n) => ({
        id: n.id,
        name: n.name,
        bitrate: n.bitrate,
        assignedDeviceId: n.assignedDeviceId,
        symbolFilePath: n.symbolFilePath || null,
        comment: n.comment ?? undefined,
        connectionStatus: "disconnected" as ConnectionStatus,
      }));
      transmitRows = project.transmitRows.map((r) => ({
        id: r.id,
        name: r.name,
        comment: r.comment,
        netId: r.netId,
        canId: r.canId,
        isExtended: r.isExtended,
        isRemote: r.isRemote,
        dlc: r.dlc,
        data: r.data,
        cycleMs: r.cycleMs,
        paused: true,
        count: 0,
        manualCount: 0,
        signalValues: r.signalValues ?? undefined,
      }));
      filters = project.filters.map((f) => f.data);
    } catch (error) {
      showOpenFailure(failure + errorText(error));
      return;
    }

    // From here an older open stops. Wait for it, and for a symbol file being
    // attached: their last command could otherwise reach the backend after the
    // reset, and add its symbols to this project.
    currentOpen = opening;
    const turn = takeSessionTurn();
    try {
      await turn.ready;
      if (opening !== currentOpen) return;
      await invoke("reset_session");
      shownOpen = opening;
      heldFailures = [];
      const { notice } = get();
      set({
        nets,
        filters,
        filterLogic: project.filterLogic ?? "and",
        transmitRows,
        activeNetId: nets.length > 0 ? nets[0].id : null,
        selectedTransmitRowId: null,
        messageNames: new Map(),
        monitorMessages: new Map(),
        expandedRows: new Set(),
        busStats: new Map(),
        selectedPlotSignals: [],
        plotData: new Map(),
        playbackState: "stopped", // going offline stops playback
        // A newer open may have failed meanwhile; keep what it said.
        notice: combineNotices(
          opening === latestOpen
            ? appWideParts(notice)
            : noticeParts(notice).filter((p) => !p.symbolNetId && !p.unsentRowId)
        ),
      });

      // Load symbol files (also updates the backend databases)
      const failures: Notice[] = [];
      for (const net of nets) {
        if (opening !== currentOpen) return;
        if (!net.symbolFilePath) continue;
        try {
          await get().loadSymbolFile(net.id, net.symbolFilePath);
        } catch (error) {
          failures.push(symbolFileFailure(net, net.symbolFilePath, error));
          set((s) => ({
            nets: s.nets.map((n) => (n.id === net.id ? { ...n, symbolsMissing: true } : n)),
          }));
        }
      }
      if (opening !== currentOpen) return;
      // Older versions didn't save it, and a wrong guess hides messages.
      if (!project.filterLogic && filters.length > 1) {
        const text =
          "This project doesn't say how its filters work together. Check whether messages must match all rules or any of them.";
        get().setNotice(combineNotices([...lastingParts(get().notice), { kind: "info", text }]));
      }
      if (failures.length > 0) {
        const { notice } = get();
        const kept = opening === latestOpen ? noticeParts(notice) : lastingParts(notice);
        get().setNotice(combineNotices([...kept, ...failures]));
      }
    } catch (error) {
      if (opening === currentOpen) {
        showOpenFailure(failure + errorText(error), heldFailures);
        heldFailures = [];
      }
    } finally {
      turn.release();
    }
  },

  // --- Plot ---

  addPlotSignal: (signal: PlotSignal) => {
    set((s) => {
      const key = `${signal.channelId}-${signal.messageId}-${signal.signalName}`;
      if (
        s.selectedPlotSignals.some(
          (sig) =>
            sig.channelId === signal.channelId &&
            sig.messageId === signal.messageId &&
            sig.signalName === signal.signalName
        )
      ) {
        return {};
      }
      const newPlotData = new Map(s.plotData);
      if (!newPlotData.has(key)) newPlotData.set(key, []);
      return {
        selectedPlotSignals: [...s.selectedPlotSignals, signal],
        plotData: newPlotData,
      };
    });
  },

  removePlotSignal: (signal: PlotSignal) => {
    set((s) => {
      const key = `${signal.channelId}-${signal.messageId}-${signal.signalName}`;
      const newPlotData = new Map(s.plotData);
      newPlotData.delete(key);
      return {
        selectedPlotSignals: s.selectedPlotSignals.filter(
          (sig) =>
            !(
              sig.channelId === signal.channelId &&
              sig.messageId === signal.messageId &&
              sig.signalName === signal.signalName
            )
        ),
        plotData: newPlotData,
      };
    });
  },

  clearPlotData: () => {
    set((s) => {
      const newPlotData = new Map<string, PlotDataPoint[]>();
      for (const signal of s.selectedPlotSignals) {
        const key = `${signal.channelId}-${signal.messageId}-${signal.signalName}`;
        newPlotData.set(key, []);
      }
      return { plotData: newPlotData };
    });
  },

  togglePlotPause: () => set((s) => ({ isPlotPaused: !s.isPlotPaused })),
  setPlotTimeWindow: (window: number) => set({ plotTimeWindow: window }),
  setPlotData: (data: Map<string, PlotDataPoint[]>) => set({ plotData: data }),
}));

// However a job stops: paused, restarted, deleted, or ended by the backend.
useCanStore.subscribe(({ transmitRows }, previous) => {
  if (transmitRows !== previous.transmitRows) {
    removeNotices((part) => isSettled(part, transmitRows));
  }
});

// Counts come back from Rust as u64 -> JS number
type u64Number = number;

/** True when at least one net is connected. */
export const useAnyConnected = () =>
  useCanStore((s) => s.nets.some((n) => n.connectionStatus === "connected"));

/** Net lookup helpers (shallow-stable). */
export const useNets = () => useCanStore(useShallow((s) => s.nets));

export const useNetName = () => {
  const nets = useNets();
  return (netId: string) => nets.find((n) => n.id === netId)?.name ?? netId;
};

// Cleanup function for unmounting
export const cleanupCanStore = () => {
  if (!backendLink) return;
  backendLink.closed = true;
  backendLink.unlisten.forEach((unlisten) => unlisten());
  clearInterval(backendLink.timer);
  backendLink = null;
};
