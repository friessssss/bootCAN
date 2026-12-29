import { afterEach, beforeEach, expect, test, vi } from "vitest";
import type {
  BusStats,
  ConnectionStatus,
  MonitorEntry,
  Net,
  PlotSignal,
  TransmitRow,
} from "../types/can";
import type { ProjectFile, ProjectNet } from "../types/project";

const { invoke, listeners, listenGate } = vi.hoisted(() => ({
  invoke: vi.fn<(command: string, args?: Record<string, unknown>) => Promise<unknown>>(),
  listeners: new Map<string, (event: { payload: unknown }) => void>(),
  /** Every `listen` waits for this. */
  listenGate: { opened: Promise.resolve() as Promise<unknown> },
}));

vi.mock("@tauri-apps/api/core", () => ({ invoke }));
vi.mock("@tauri-apps/api/event", () => ({
  listen: async (name: string, handler: (event: { payload: unknown }) => void) => {
    await listenGate.opened;
    listeners.set(name, handler);
    return () => listeners.delete(name);
  },
}));

import { cleanupCanStore, useCanStore } from "./canStore";

const initialState = useCanStore.getState();
const store = () => useCanStore.getState();
const rowById = (id: string) => store().transmitRows.find((r) => r.id === id);
const callsTo = (command: string) => invoke.mock.calls.filter(([name]) => name === command);

function net(id: string, connectionStatus: ConnectionStatus = "connected"): Net {
  return {
    id,
    name: id,
    bitrate: 500000,
    assignedDeviceId: "vcan0",
    symbolFilePath: null,
    connectionStatus,
  };
}

function row(id: string, overrides: Partial<TransmitRow> = {}): TransmitRow {
  return {
    id,
    name: id,
    comment: "",
    netId: "a",
    canId: 0x100,
    isExtended: false,
    isRemote: false,
    dlc: 1,
    data: [1],
    cycleMs: 100,
    paused: true,
    count: 0,
    manualCount: 0,
    ...overrides,
  };
}

const running = (id: string, jobId: string, overrides: Partial<TransmitRow> = {}) =>
  row(id, { paused: false, backendJobId: jobId, ...overrides });

/** Attaches a file that is chosen at once. */
const attach = (netId: string, filePath: string) =>
  store().attachSymbolFile(netId, async () => filePath);

/** Lets everything that isn't held run as far as it can. */
const settle = () => new Promise((resolve) => setTimeout(resolve));

/** Makes one command wait until the returned function is called. */
function hold(command: string) {
  let release!: (value?: unknown) => void;
  const held = new Promise((resolve) => (release = resolve));
  invoke.mockImplementation(async (name) => (name === command ? held : undefined));
  return release;
}

beforeEach(() => {
  invoke.mockReset();
  invoke.mockResolvedValue(undefined);
  listenGate.opened = Promise.resolve();
  useCanStore.setState(initialState, true);
});

afterEach(() => {
  cleanupCanStore();
});

test("periodic-jobs-ended pauses only the rows it names", async () => {
  await store().initializeBackend();
  const other = running("r3", "job3");
  useCanStore.setState({
    nets: [net("a")],
    transmitRows: [running("r1", "job1"), running("r2", "job2"), other],
  });

  listeners.get("periodic-jobs-ended")!({ payload: { jobIds: ["job1", "job2"] } });

  for (const id of ["r1", "r2"]) {
    expect(rowById(id)!.paused).toBe(true);
    expect(rowById(id)!.backendJobId).toBeUndefined();
  }
  expect(rowById("r3")).toBe(other);
});

test("cleanup releases the listeners and allows a new start", async () => {
  await store().initializeBackend();
  expect(listeners.has("periodic-jobs-ended")).toBe(true);
  cleanupCanStore();
  expect(listeners.size).toBe(0);
  await store().initializeBackend();
  expect(listeners.has("periodic-jobs-ended")).toBe(true);
});

/** A backend that still runs what an earlier page left behind. */
function leftoverBackend() {
  const left = { jobs: ["job1"], connected: ["a"] };
  invoke.mockImplementation(async (name) => {
    if (name === "go_offline") Object.assign(left, { jobs: [], connected: [] });
    if (name === "get_interfaces") return [];
    if (name === "get_trace_window")
      return { recording: true, frameCount: 7, truncated: false, epoch: 3, frames: [] };
  });
  return left;
}

test("a new page first stops what an earlier page left running", async () => {
  const left = leftoverBackend();
  await store().initializeBackend();
  expect(invoke.mock.calls[0]).toEqual(["go_offline"]);
  expect(left).toEqual({ jobs: [], connected: [] });
});

test("a new page shows a recording that is still running", async () => {
  leftoverBackend();
  await store().initializeBackend();
  expect(store()).toMatchObject({ isRecording: true, traceEpoch: 3, traceFrameCount: 7 });
});

test("nothing starts if the earlier page's session can't be stopped", async () => {
  const log = vi.spyOn(console, "error").mockImplementation(() => {});
  answer({ go_offline: new Error("no answer") });
  await store().initializeBackend();
  expect(listeners.size).toBe(0);
  expect(store().notice?.text).toContain("no answer");
  log.mockRestore();
});

test("a slow driver doesn't hold up the listeners, and its old answer is ignored", async () => {
  const listed = hold("get_interfaces");
  await store().initializeBackend();
  expect(listeners.size).toBe(8);

  const now = [{ id: "pcan_usb1" }];
  listeners.get("interfaces-changed")!({ payload: now });
  listed([{ id: "vcan0" }]);
  await settle();
  expect(store().availableInterfaces).toBe(now);
});

test("the interfaces are listed even if no event comes", async () => {
  answer({ get_interfaces: [{ id: "vcan0" }] });
  await store().initializeBackend();
  await settle();
  expect(store().availableInterfaces).toEqual([{ id: "vcan0" }]);
});

test.each(["go_offline", "a listener"])(
  "cleanup while waiting for %s leaves nothing behind",
  async (step) => {
    const timer = vi.spyOn(globalThis, "setInterval");
    let release: (value?: unknown) => void;
    if (step === "go_offline") {
      release = hold("go_offline");
    } else {
      listenGate.opened = new Promise((resolve) => (release = resolve));
    }
    const starting = store().initializeBackend();
    await settle();

    cleanupCanStore();
    release!([]);
    await starting;
    expect(listeners.size).toBe(0);
    expect(timer).not.toHaveBeenCalled();

    await store().initializeBackend();
    expect(listeners.size).toBe(8);
    expect(timer).toHaveBeenCalledTimes(1);
    timer.mockRestore();
  }
);

test("a failed start leaves no listeners behind", async () => {
  const log = vi.spyOn(console, "error").mockImplementation(() => {});
  let calls = 0;
  listenGate.opened = {
    then: (resolve: () => void, reject: (error: Error) => void) =>
      ++calls === 3 ? reject(new Error("no events")) : resolve(),
  } as unknown as Promise<unknown>;
  await store().initializeBackend();
  expect(calls).toBe(3);
  expect(listeners.size).toBe(0);
  log.mockRestore();
});

test.each<ConnectionStatus>(["connecting", "connected", "error"])(
  "removing a net that is %s disconnects it",
  async (status) => {
    useCanStore.setState({ nets: [net("a", status)] });
    await store().removeNet("a");
    expect(callsTo("disconnect_channel")).toEqual([["disconnect_channel", { channelId: "a" }]]);
    expect(store().nets).toEqual([]);
  }
);

test("removing a net keeps its rows without a net", async () => {
  const other = running("r2", "job2", { netId: "b" });
  useCanStore.setState({
    nets: [net("a"), net("b")],
    transmitRows: [running("r1", "job1"), other],
  });
  await store().removeNet("a");
  expect(rowById("r1")).toMatchObject({ netId: null, paused: true });
  expect(rowById("r1")!.backendJobId).toBeUndefined();
  expect(rowById("r2")).toBe(other);
});

test("a net removed while connecting does not stay connected", async () => {
  useCanStore.setState({ nets: [net("a", "disconnected")] });
  const connected = hold("connect_channel");
  const connecting = store().connectNet("a");
  await store().removeNet("a");
  invoke.mockClear();
  connected();
  await connecting;
  expect(callsTo("disconnect_channel")).toHaveLength(1);
});

test("connecting twice asks the backend once", async () => {
  useCanStore.setState({ nets: [net("a", "disconnected")] });
  await Promise.all([store().connectNet("a"), store().connectNet("a")]);
  await store().connectNet("a");
  expect(callsTo("connect_channel")).toHaveLength(1);
  expect(store().nets[0].connectionStatus).toBe("connected");
});

test("a row without a net never reaches the backend", async () => {
  useCanStore.setState({ nets: [net("a")], transmitRows: [row("r1", { netId: null })] });
  await store().sendTransmitRowOnce("r1");
  await store().toggleTransmitRowPaused("r1");
  await store().updateTransmitRow("r1", { cycleMs: 50, paused: false });
  expect(invoke).not.toHaveBeenCalled();
});

test.each([
  ["no net", null],
  ["an offline net", "off"],
])("moving a running row to %s stops and pauses it", async (_, netId) => {
  useCanStore.setState({
    nets: [net("a"), net("off", "disconnected")],
    transmitRows: [running("r1", "job1")],
  });
  await store().updateTransmitRow("r1", { netId });
  expect(callsTo("stop_periodic_transmit")).toHaveLength(1);
  expect(callsTo("start_periodic_transmit")).toHaveLength(0);
  expect(rowById("r1")).toMatchObject({ netId, paused: true });
  expect(rowById("r1")!.backendJobId).toBeUndefined();
});

test("moving a running row to another connected net restarts it there", async () => {
  useCanStore.setState({ nets: [net("a"), net("b")], transmitRows: [running("r1", "job1")] });
  invoke.mockImplementation(async (name) =>
    name === "start_periodic_transmit" ? "job2" : undefined
  );
  await store().updateTransmitRow("r1", { netId: "b" });
  expect(callsTo("start_periodic_transmit")[0][1]).toMatchObject({ frame: { channel: "b" } });
  expect(rowById("r1")).toMatchObject({ netId: "b", paused: false, backendJobId: "job2" });
});

test.each<[string, () => unknown]>([
  ["paused", () => store().toggleTransmitRowPaused("r1")],
  [
    "ended",
    () => listeners.get("periodic-jobs-ended")!({ payload: { jobIds: ["job1"] } }),
  ],
  ["moved to no net", () => store().updateTransmitRow("r1", { netId: null })],
  ["moved to an offline net", () => store().updateTransmitRow("r1", { netId: "off" })],
  ["left without a net", () => store().removeNet("a")],
  ["deleted", () => store().removeTransmitRow("r1")],
  ["replaced by a project", () => useCanStore.setState({ transmitRows: [row("r1")] })],
])("a row that is %s while an edit stops it does not restart", async (_, change) => {
  await store().initializeBackend();
  useCanStore.setState({
    nets: [net("a"), net("off", "disconnected")],
    transmitRows: [running("r1", "job1")],
  });
  const stopped = hold("stop_periodic_transmit");
  const editing = store().updateTransmitRow("r1", { cycleMs: 50 });
  const changing = change();
  await settle();
  stopped();
  await Promise.all([editing, changing]);
  expect(callsTo("start_periodic_transmit")).toEqual([]);
  expect(rowById("r1")?.paused ?? true).toBe(true);
  expect(rowById("r1")?.backendJobId).toBeUndefined();
});

test("two edits at once restart the row once, with both", async () => {
  useCanStore.setState({ nets: [net("a"), net("b")], transmitRows: [running("r1", "job1")] });
  const stopped = hold("stop_periodic_transmit");
  const edits = [
    store().updateTransmitRow("r1", { cycleMs: 50 }),
    store().updateTransmitRow("r1", { netId: "b" }),
  ];
  stopped();
  await Promise.all(edits);
  expect(callsTo("start_periodic_transmit")).toMatchObject([
    ["start_periodic_transmit", { frame: { channel: "b" }, intervalMs: 50 }],
  ]);
});

test("a job that ends during an edit stays ended", async () => {
  await store().initializeBackend();
  useCanStore.setState({ nets: [net("a")], transmitRows: [running("r1", "job1")] });
  const updated = hold("update_periodic_transmit");
  const editing = store().updateTransmitRow("r1", { data: [2] });
  listeners.get("periodic-jobs-ended")!({ payload: { jobIds: ["job1"] } });
  updated();
  await editing;
  expect(rowById("r1")).toMatchObject({ data: [2], paused: true });
  expect(rowById("r1")!.backendJobId).toBeUndefined();
});

test("starting a row twice starts one job", async () => {
  useCanStore.setState({ nets: [net("a")], transmitRows: [row("r1")] });
  const started = hold("start_periodic_transmit");
  const clicks = [store().toggleTransmitRowPaused("r1"), store().toggleTransmitRowPaused("r1")];
  started("job1");
  await Promise.all(clicks);
  expect(callsTo("start_periodic_transmit")).toHaveLength(1);
  expect(rowById("r1")).toMatchObject({ paused: false, backendJobId: "job1" });
});

test.each<[string, () => unknown]>([
  ["deleted", () => store().removeTransmitRow("r1")],
  ["edited", () => store().updateTransmitRow("r1", { data: [9] })],
  ["left without a net", () => store().removeNet("a")],
])("a job is stopped if its row was %s while it started", async (_, change) => {
  useCanStore.setState({ nets: [net("a")], transmitRows: [row("r1")] });
  const started = hold("start_periodic_transmit");
  const starting = store().toggleTransmitRowPaused("r1");
  await change();
  started("job1");
  await starting;
  expect(callsTo("stop_periodic_transmit")).toEqual([
    ["stop_periodic_transmit", { jobId: "job1" }],
  ]);
  expect(rowById("r1")?.backendJobId).toBeUndefined();
  expect(rowById("r1")?.paused ?? true).toBe(true);
});

test("a job that ended before its start was answered is not shown as running", async () => {
  await store().initializeBackend();
  useCanStore.setState({ nets: [net("a")], transmitRows: [row("r1")] });
  const started = hold("start_periodic_transmit");
  const starting = store().toggleTransmitRowPaused("r1");
  listeners.get("periodic-jobs-ended")!({ payload: { jobIds: ["job1"] } });
  started("job1");
  await starting;
  expect(rowById("r1")!.paused).toBe(true);
  expect(rowById("r1")!.backendJobId).toBeUndefined();
});

// --- Projects and notices ---

const TOO_NEW =
  "This project was saved by a newer version of bootCAN (file version 3.0). Update bootCAN to open it.";

function projectNet(id: string, symbolFilePath: string | null = null): ProjectNet {
  return { id, name: id, bitrate: 250000, assignedDeviceId: "vcan1", symbolFilePath, comment: null };
}

function projectFile(overrides: Partial<ProjectFile> = {}): ProjectFile {
  return {
    version: "2.0",
    nets: [projectNet("n1", "/n1.sym"), projectNet("n2", "/n2.dbc")],
    filters: [{ data: { type: "idExact", idExact: 5 } }],
    transmitRows: [
      {
        id: "p1",
        name: "p1",
        comment: "",
        netId: "n1",
        canId: 1,
        isExtended: false,
        isRemote: false,
        dlc: 1,
        data: [1],
        cycleMs: 10,
        signalValues: null,
      },
    ],
    ...overrides,
  };
}

/** Answers commands by name; an Error is thrown as the plain text Tauri gives. */
function answer(replies: Record<string, unknown>) {
  invoke.mockImplementation(async (name) => {
    const reply = replies[name];
    if (reply instanceof Error) throw reply.message;
    return reply;
  });
}

/** An online session with something in every part a new project replaces. */
function fillSession() {
  const signal = { channelId: "a", messageId: 1, signalName: "s" };
  useCanStore.setState({
    nets: [net("a")],
    activeNetId: "a",
    transmitRows: [running("r1", "job1")],
    selectedTransmitRowId: "r1",
    selectedPlotSignals: [signal as PlotSignal],
    plotData: new Map([["a-1-s", [{ time: 0, value: 1 }]]]),
    monitorMessages: new Map([["a-1-rx", {} as MonitorEntry]]),
    expandedRows: new Set(["a-1-rx"]),
    busStats: new Map([["a", {} as BusStats]]),
    messageNames: new Map([["a", new Map([[1, "One"]])]]),
    playbackState: "playing",
  });
}

test.each([
  ["refused", { load_project: new Error(TOO_NEW) }],
  ["not shaped like a project", { load_project: { version: "2.0" } }],
])("a project that is %s changes nothing", async (_, replies) => {
  fillSession();
  const before = store();
  answer(replies);

  await store().loadProject("/bad.bootcan");

  expect(invoke.mock.calls.map(([name]) => name)).toEqual(["load_project"]);
  const { notice, ...after } = store();
  const { notice: _none, ...unchanged } = before;
  for (const [key, value] of Object.entries(unchanged)) {
    expect(after[key as keyof typeof after], key).toBe(value);
  }
  expect(notice?.kind).toBe("error");
});

test("a refused project shows the reason as it is", async () => {
  answer({ load_project: new Error(TOO_NEW) });
  await store().loadProject("/new.bootcan");
  expect(store().notice).toEqual({ kind: "error", text: TOO_NEW });
});

test("opening a project goes offline first and starts from a clean session", async () => {
  fillSession();
  store().setNotice({ kind: "error", text: "old" });
  answer({ load_project: projectFile(), get_message_names: { "1": "One" } });

  await store().loadProject("/good.bootcan");

  expect(invoke.mock.calls.map(([name]) => name)).toEqual([
    "load_project",
    "reset_session",
    "load_dbc",
    "get_message_names",
    "load_dbc",
    "get_message_names",
  ]);
  const s = store();
  expect(s.nets).toMatchObject([
    { id: "n1", bitrate: 250000, symbolFilePath: "/n1.sym", connectionStatus: "disconnected" },
    { id: "n2", bitrate: 250000, symbolFilePath: "/n2.dbc", connectionStatus: "disconnected" },
  ]);
  expect(s.transmitRows).toMatchObject([{ id: "p1", paused: true, count: 0 }]);
  expect(s.transmitRows[0].backendJobId).toBeUndefined();
  expect(s.filters).toEqual([{ type: "idExact", idExact: 5 }]);
  expect(s.activeNetId).toBe("n1");
  expect(s.selectedTransmitRowId).toBeNull();
  expect([...s.messageNames.keys()]).toEqual(["n1", "n2"]);
  expect(s.selectedPlotSignals).toEqual([]);
  for (const part of [s.plotData, s.monitorMessages, s.busStats, s.expandedRows]) {
    expect(part.size).toBe(0);
  }
  expect(s.playbackState).toBe("stopped");
  expect(s.notice).toBeNull();
});

test("the old session stays until the backend is offline", async () => {
  fillSession();
  const before = store();
  answer({ load_project: projectFile(), reset_session: new Error("busy") });
  await store().loadProject("/good.bootcan");
  expect(store().nets).toBe(before.nets);
  expect(store().transmitRows).toBe(before.transmitRows);
  expect(callsTo("load_dbc")).toEqual([]);
  expect(store().notice).toEqual({ kind: "error", text: "Couldn't open the project: busy" });
});

test("a project opens without the symbol files that fail, and names each one", async () => {
  answer({ load_project: projectFile(), load_dbc: new Error("no such file") });
  await store().loadProject("/good.bootcan");
  expect(store().nets.map((n) => n.symbolsMissing)).toEqual([true, true]);
  expect(store().notice?.kind).toBe("error");
  expect(store().notice?.text).toContain("n1.sym for n1: no such file");
  expect(store().notice?.text).toContain("n2.dbc for n2: no such file");

  // Saving keeps the files in the project, for example for another computer.
  await store().saveProject("/good.bootcan");
  const [[, saved]] = callsTo("save_project");
  expect((saved!.nets as ProjectNet[]).map((n) => n.symbolFilePath)).toEqual([
    "/n1.sym",
    "/n2.dbc",
  ]);
});

test("a missing symbol file can be found or detached", async () => {
  useCanStore.setState({
    nets: ["a", "b"].map((id) => ({ ...net(id), symbolFilePath: "/old.sym", symbolsMissing: true })),
  });
  answer({ get_message_names: {} });
  await attach("a", "/new.sym");
  store().removeSymbolFile("b");
  expect(store().nets.map((n) => [n.symbolFilePath, !!n.symbolsMissing])).toEqual([
    ["/new.sym", false],
    [null, false],
  ]);
});

const TWO_RULES = [
  { data: { type: "idExact", idExact: 5 } },
  { data: { type: "idExact", idExact: 6 } },
];

test("a project keeps how its filters work together", async () => {
  store().setFilterLogic("or");
  await store().saveProject("/p.bootcan");
  expect(callsTo("save_project")[0][1]).toMatchObject({ filterLogic: "or" });

  store().setFilterLogic("and");
  answer({ load_project: projectFile({ nets: [], filters: TWO_RULES, filterLogic: "or" }) });
  await store().loadProject("/p.bootcan");
  expect(store().filterLogic).toBe("or");
  expect(store().notice).toBeNull();
});

test("a project from before that starts with all rules, and says so if it matters", async () => {
  store().setFilterLogic("or");
  answer({ load_project: projectFile({ nets: [], filterLogic: null }) });
  await store().loadProject("/one.bootcan");
  expect(store().filterLogic).toBe("and");
  expect(store().notice).toBeNull();

  answer({ load_project: projectFile({ nets: [], filters: TWO_RULES, filterLogic: null }) });
  await store().loadProject("/two.bootcan");
  expect(store().notice).toMatchObject({ kind: "info" });
  expect(store().notice!.text).toContain("all rules or any of them");
});

test("opening a project keeps a notice about the driver, below any new one", async () => {
  const driver = {
    kind: "error",
    text: "The driver has stopped.",
    action: "checkSetup",
    appWide: true,
  } as const;
  store().setNotice(driver);
  answer({ load_project: new Error(TOO_NEW) });
  await store().loadProject("/new.bootcan");
  expect(store().notice).toMatchObject({ action: "checkSetup" });
  expect(store().notice!.text).toBe(`The driver has stopped.\n${TOO_NEW}`);

  answer({ load_project: projectFile(), load_dbc: new Error("no such file") });
  await store().loadProject("/good.bootcan");
  expect(store().notice).toMatchObject({ action: "checkSetup" });
  expect(store().notice!.text).toContain("The driver has stopped.\nCouldn't load symbol file");
  expect(store().notice!.text).not.toContain(TOO_NEW);

  answer({ load_project: projectFile({ nets: [] }) });
  await store().loadProject("/empty.bootcan");
  expect(store().notice).toEqual(driver);
});

test.each<[string, string, () => Promise<unknown>]>([
  ["sending once", "send_message", () => store().sendTransmitRowOnce("r1")],
  ["starting a cyclic message", "start_periodic_transmit", () => store().toggleTransmitRowPaused("r1")],
  ["disconnecting", "disconnect_channel", () => store().disconnectNet("a")],
])("a failure of %s is shown", async (_, command, act) => {
  const log = vi.spyOn(console, "error").mockImplementation(() => {});
  useCanStore.setState({ nets: [net("a")], transmitRows: [row("r1")] });
  answer({ [command]: new Error("the queue is full") });
  await act();
  expect(store().notice).toMatchObject({ kind: "error" });
  expect(store().notice!.text).toContain("the queue is full");
  log.mockRestore();
});

test("a send that works removes the notice about the last one", async () => {
  useCanStore.setState({ nets: [net("a")], transmitRows: [row("r1")] });
  store().setNotice({ kind: "error", text: "Couldn't send r1: the queue is full" });
  await store().sendTransmitRowOnce("r1");
  expect(store().notice).toBeNull();
});

/** Starts with a backend that has nothing to show and accepts every command. */
async function startQuietly() {
  const trace = { recording: false, frameCount: 0, truncated: false, epoch: 0, frames: [] };
  answer({ get_trace_window: trace, get_interfaces: [] });
  await store().initializeBackend();
}

/** What the backend says when a running job's frame isn't accepted. */
const sendFails = (jobId: string, error = "the queue is full") =>
  listeners.get("periodic-send-failed")!({ payload: { jobId, error } });
const unsent = (name: string, error = "the queue is full") =>
  `Couldn't send the cyclic message ${name}: ${error}`;

test("running messages that can't be sent are named, and keep running", async () => {
  await startQuietly();
  const rows = [running("r1", "job1"), running("r2", "job2")];
  useCanStore.setState({ nets: [net("a")], transmitRows: rows });

  sendFails("job1");
  expect(store().notice).toMatchObject({ kind: "error", text: unsent("r1") });
  // Neither replaces the other, and a repeat doesn't add up.
  sendFails("job2");
  sendFails("job1", "bus off");
  expect(store().notice!.text).toBe(`${unsent("r2")}\n${unsent("r1", "bus off")}`);
  sendFails("gone");
  expect(store().notice!.text).toBe(`${unsent("r2")}\n${unsent("r1", "bus off")}`);
  expect(store().transmitRows).toBe(rows);

  await store().toggleTransmitRowPaused("r1");
  expect(callsTo("stop_periodic_transmit")).toEqual([
    ["stop_periodic_transmit", { jobId: "job1" }],
  ]);
});

test("a message that can't be sent doesn't hide another notice", async () => {
  await startQuietly();
  useCanStore.setState({ nets: [net("a")], transmitRows: [running("r1", "job1")] });
  store().setNotice({ kind: "info", text: "bootCAN is up to date." });
  sendFails("job1");
  expect(store().notice).toMatchObject({
    kind: "error",
    text: `bootCAN is up to date.\n${unsent("r1")}`,
  });
});

test("a first frame that fails before the start is answered is still reported", async () => {
  await startQuietly();
  useCanStore.setState({ nets: [net("a")], transmitRows: [row("r1")] });
  const answerStart = hold("start_periodic_transmit");
  const starting = store().toggleTransmitRowPaused("r1");
  sendFails("job1");
  expect(store().notice).toBeNull();
  answerStart("job1");
  await starting;
  expect(rowById("r1")!.backendJobId).toBe("job1");
  expect(store().notice!.text).toBe(unsent("r1"));
});

test("a problem that is solved takes only its own part of the notice away", async () => {
  await startQuietly();
  useCanStore.setState({ nets: [net("a")], transmitRows: [running("r1", "job1")] });
  store().setNotice({ kind: "error", text: "Couldn't send r1: the queue is full" });
  sendFails("job1");
  await store().sendTransmitRowOnce("r1");
  expect(store().notice!.text).toBe(unsent("r1"));
});

test.each<[string, Record<string, unknown>, () => Promise<unknown>, string]>([
  ["a project that can't be read", { load_project: new Error(TOO_NEW) }, () => store().loadProject("/c"), TOO_NEW],
  [
    "a project that can't replace the session",
    { load_project: projectFile(), reset_session: new Error("busy") },
    () => store().loadProject("/c"),
    "Couldn't open the project: busy",
  ],
  [
    "a symbol file that can't be loaded",
    { load_dbc: new Error("line 3") },
    () => attach("a", "/old.sym"),
    "Couldn't load symbol file old.sym for a: line 3",
  ],
])("%s keeps the notice about a message that still can't be sent", async (_, replies, act, text) => {
  await startQuietly();
  useCanStore.setState({ nets: [net("a")], transmitRows: [running("r1", "job1")] });
  sendFails("job1");
  answer(replies);
  await act();
  expect(store().notice!.text.split("\n").sort()).toEqual([text, unsent("r1")].sort());
});

test.each<[string, () => unknown]>([
  ["is stopped", () => store().toggleTransmitRowPaused("r1")],
  ["is restarted", () => store().updateTransmitRow("r1", { cycleMs: 50 })],
  ["is deleted", () => store().removeTransmitRow("r1")],
  ["loses its net", () => store().removeNet("a")],
  ["ends", () => listeners.get("periodic-jobs-ended")!({ payload: { jobIds: ["job1"] } })],
])("when a message that can't be sent %s, only its own notice goes", async (_, act) => {
  await startQuietly();
  answer({ start_periodic_transmit: "job3" });
  const rows = [running("r1", "job1"), running("r2", "job2", { netId: "b" })];
  useCanStore.setState({ nets: [net("a"), net("b")], transmitRows: rows });
  store().setNotice({ kind: "info", text: "bootCAN is up to date." });
  sendFails("job1");
  sendFails("job2");
  await act();
  expect(store().notice!.text).toBe(`bootCAN is up to date.\n${unsent("r2")}`);
});

test("a restarted message that still can't be sent is reported again", async () => {
  await startQuietly();
  answer({ start_periodic_transmit: "job2" });
  useCanStore.setState({ nets: [net("a")], transmitRows: [running("r1", "job1")] });
  sendFails("job1");
  await store().updateTransmitRow("r1", { cycleMs: 50 });
  expect(store().notice).toBeNull();
  sendFails("job2", "bus off");
  expect(store().notice!.text).toBe(unsent("r1", "bus off"));
  // Changing its data or counting goes on with the same job.
  await store().updateTransmitRow("r1", { data: [2] });
  expect(store().notice!.text).toBe(unsent("r1", "bus off"));
});

/**
 * Such a component is drawn again for every change of the store, so also for
 * every step of scrolling in the trace and for every batch of frames.
 */
test("every component says which part of the store it uses", () => {
  const sources = import.meta.glob<string>("../**/*.tsx", {
    query: "?raw",
    import: "default",
    eager: true,
  });
  expect(Object.keys(sources).length).toBeGreaterThan(10);
  const whole = Object.keys(sources).filter((file) => /useCanStore\(\s*\)/.test(sources[file]));
  expect(whole).toEqual([]);
});

test("a new trace starts at its end again", async () => {
  const trace = { recording: true, frameCount: 0, truncated: false, epoch: 1, frames: [] };
  answer({ start_trace: trace, clear_trace: trace, load_trace: 0, get_trace_frames: [] });
  for (const restart of [
    () => store().toggleRecording(),
    () => store().clearMessages(),
    () => store().loadTrace("/a.trc"),
  ]) {
    useCanStore.setState({ isRecording: false });
    store().setTraceScrollTop(440);
    await restart();
    expect(store().traceScrollTop).toBeNull();
  }
});

test("a lost adapter is shown with the reason", async () => {
  const log = vi.spyOn(console, "warn").mockImplementation(() => {});
  await store().initializeBackend();
  useCanStore.setState({ nets: [net("a")] });
  listeners.get("channel-error")!({ payload: { channelId: "a", error: "device lost" } });
  expect(store().nets[0].connectionStatus).toBe("error");
  expect(store().notice).toMatchObject({ kind: "error", text: "a was disconnected: device lost" });
  log.mockRestore();
});

test("a failed save shows a notice that the next good save removes", async () => {
  answer({ save_project: new Error("disk full") });
  await store().saveProject("/p.bootcan");
  expect(store().notice).toEqual({
    kind: "error",
    text: "Couldn't save the project: disk full",
  });
  answer({});
  await store().saveProject("/p.bootcan");
  expect(store().notice).toBeNull();
});

test("a failed connect shows a notice that connecting that net removes", async () => {
  useCanStore.setState({ nets: [net("a", "disconnected"), net("b", "disconnected")] });
  answer({ connect_channel: new Error("no driver") });
  await store().connectNet("a");
  const failure = { kind: "error", text: "Couldn't connect a: no driver" };
  expect(store().notice).toEqual(failure);
  expect(store().nets[0].connectionStatus).toBe("error");

  answer({});
  await store().connectNet("b");
  expect(store().notice).toEqual(failure);
  await store().connectNet("a");
  expect(store().notice).toBeNull();
});

test("a symbol file that can't be attached shows a notice and keeps the net", async () => {
  useCanStore.setState({ nets: [net("a")] });
  const before = store().nets;
  answer({ load_dbc: new Error("line 3") });
  await attach("a", "C:\\cans\\a.sym");
  expect(store().nets).toBe(before);
  expect(store().notice).toMatchObject({
    kind: "error",
    text: "Couldn't load symbol file a.sym for a: line 3",
  });
});

test.each<[string, () => unknown, ConnectionStatus | undefined]>([
  ["removed", () => useCanStore.setState({ nets: [] }), undefined],
  ["disconnected", () => store().disconnectNet("a"), "disconnected"],
  [
    "replaced by a project",
    () => useCanStore.setState({ nets: [net("a", "disconnected")] }),
    "disconnected",
  ],
])("a failed connect says nothing if the net was %s", async (_, change, status) => {
  const log = vi.spyOn(console, "error").mockImplementation(() => {});
  useCanStore.setState({ nets: [net("a", "disconnected")] });
  let fail!: (reason: string) => void;
  const connected = new Promise((_resolve, reject) => (fail = reject));
  invoke.mockImplementation(async (name) => (name === "connect_channel" ? connected : undefined));
  const connecting = store().connectNet("a");
  await change();
  fail("no driver");
  await connecting;
  expect(store().notice).toBeNull();
  expect(store().nets[0]?.connectionStatus).toBe(status);
  log.mockRestore();
});

test("attaching a symbol file clears only that net's earlier failure", async () => {
  answer({ load_project: projectFile(), load_dbc: new Error("no such file") });
  await store().loadProject("/good.bootcan");
  answer({ get_message_names: {} });

  await attach("n1", "/other.sym");
  expect(store().notice).toMatchObject({
    kind: "error",
    text: "Couldn't load symbol file n2.dbc for n2: no such file",
  });
  await attach("n1", "/other.sym");
  expect(store().notice?.text).toContain("n2.dbc");
  await attach("n2", "/other.dbc");
  expect(store().notice).toBeNull();

  const unrelated = { kind: "error" as const, text: "Couldn't save the project: disk full" };
  store().setNotice(unrelated);
  await attach("n1", "/other.sym");
  expect(store().notice).toEqual(unrelated);
});

// --- Overlapping opens ---

/** Records commands and lets a test answer each one when it wants to. */
function openByHand() {
  const waiting: { call: string; answer: (reply: unknown) => void }[] = [];
  invoke.mockImplementation((name, args) => {
    const file = (args?.filePath as string | undefined) ?? args?.channelId ?? "";
    return new Promise((resolve, reject) =>
      waiting.push({
        call: `${name} ${file}`.trim(),
        answer: (reply) => (reply instanceof Error ? reject(reply.message) : resolve(reply)),
      })
    );
  });
  return {
    waiting: () => waiting.map((w) => w.call),
    async reply(call: string, value?: unknown) {
      const index = waiting.findIndex((w) => w.call === call);
      expect(index, `${call} is waiting`).toBeGreaterThanOrEqual(0);
      waiting.splice(index, 1)[0].answer(value);
      await settle();
    },
  };
}

const projectA = projectFile({ nets: [projectNet("n1", "/a1.sym"), projectNet("n2", "/a2.sym")] });
const projectB = projectFile({ nets: [{ ...projectNet("n1", "/b1.sym"), name: "B" }] });

/** Finishes opening project B and checks that nothing of A is left. */
async function finishB(backend: ReturnType<typeof openByHand>, opens: Promise<void>[]) {
  await backend.reply("reset_session");
  expect(backend.waiting()).toEqual(["load_dbc /b1.sym"]);
  await backend.reply("load_dbc /b1.sym");
  await backend.reply("get_message_names n1", { "2": "FromB" });
  await Promise.all(opens);
  expect(backend.waiting()).toEqual([]);
  expect(store().nets).toMatchObject([{ id: "n1", name: "B", symbolFilePath: "/b1.sym" }]);
  expect(store().messageNames).toEqual(new Map([["n1", new Map([[2, "FromB"]])]]));
  expect(store().notice).toBeNull();
}

test.each([
  ["read", projectA],
  ["can't be read", new Error("broken")],
])("an older project that is %s late is not opened", async (_, reply) => {
  const backend = openByHand();
  const opens = [store().loadProject("/a"), store().loadProject("/b")];
  await backend.reply("load_project /b", projectB);
  await backend.reply("load_project /a", reply);
  await finishB(backend, opens);
});

test.each([
  ["loads", undefined],
  ["fails", new Error("line 3")],
])("a newer project waits for the older symbol file that %s, then replaces it", async (_, reply) => {
  const backend = openByHand();
  const opens = [store().loadProject("/a")];
  await backend.reply("load_project /a", projectA);
  await backend.reply("reset_session");
  opens.push(store().loadProject("/b"));
  await backend.reply("load_project /b", projectB);

  // Resetting now would let the backend add A's symbols to B afterwards.
  expect(backend.waiting()).toEqual(["load_dbc /a1.sym"]);
  await backend.reply("load_dbc /a1.sym", reply);
  if (!reply) await backend.reply("get_message_names n1", { "1": "FromA" });
  await finishB(backend, opens);
});

test("a newer project waits for the older one to go offline", async () => {
  const backend = openByHand();
  const opens = [store().loadProject("/a")];
  await backend.reply("load_project /a", projectA);
  opens.push(store().loadProject("/b"));
  await backend.reply("load_project /b", projectB);
  expect(backend.waiting()).toEqual(["reset_session"]);
  await backend.reply("reset_session");
  await finishB(backend, opens);
});

test("a newer project that can't be read leaves the open one complete", async () => {
  const backend = openByHand();
  const opens = [store().loadProject("/a")];
  await backend.reply("load_project /a", projectA);
  opens.push(store().loadProject("/b"));
  await backend.reply("load_project /b", new Error(TOO_NEW));
  await backend.reply("reset_session");
  for (const [file, id] of [["/a1.sym", "n1"], ["/a2.sym", "n2"]]) {
    await backend.reply(`load_dbc ${file}`);
    await backend.reply(`get_message_names ${id}`, {});
  }
  await Promise.all(opens);
  expect([...store().messageNames.keys()]).toEqual(["n1", "n2"]);
  expect(store().notice).toEqual({ kind: "error", text: TOO_NEW });
});

test("an open that made an older one stop goes on if the next one can't be read", async () => {
  const backend = openByHand();
  const opens = [store().loadProject("/a")];
  await backend.reply("load_project /a", projectA);
  await backend.reply("reset_session");
  opens.push(store().loadProject("/b"));
  await backend.reply("load_project /b", projectB);
  opens.push(store().loadProject("/c"));
  await backend.reply("load_dbc /a1.sym");
  await backend.reply("get_message_names n1", {});
  await backend.reply("load_project /c", new Error(TOO_NEW));
  expect(store().notice?.text).toBe(TOO_NEW);
  store().setNotice(null);
  await finishB(backend, opens);
});

test("an older open that can't go offline says nothing once a newer one took over", async () => {
  const backend = openByHand();
  const opens = [store().loadProject("/a")];
  await backend.reply("load_project /a", projectA);
  opens.push(store().loadProject("/b"));
  await backend.reply("load_project /b", projectB);
  await backend.reply("reset_session", new Error("busy"));
  expect(store().notice).toBeNull();
  await finishB(backend, opens);
});

// --- Attaching a symbol file while a project opens ---

test.each([
  ["load_dbc", "loads", undefined],
  ["load_dbc", "fails", new Error("line 3")],
  ["get_message_names", "loads", undefined],
  ["get_message_names", "fails", new Error("line 3")],
])("a project waits for an attach in %s that %s, then replaces it", async (step, _, reply) => {
  useCanStore.setState({ nets: [net("n1", "disconnected")] });
  const backend = openByHand();
  const attaching = attach("n1", "/old.sym");
  await settle();
  if (step === "get_message_names") await backend.reply("load_dbc /old.sym");
  const opens = [store().loadProject("/b")];
  await backend.reply("load_project /b", projectB);

  // Resetting now would let the backend add the old symbols to B afterwards.
  const waitingFor = step === "load_dbc" ? "load_dbc /old.sym" : "get_message_names n1";
  expect(backend.waiting()).toEqual([waitingFor]);
  await backend.reply(waitingFor, reply ?? {});
  if (step === "load_dbc" && !reply) {
    await backend.reply("get_message_names n1", { "1": "Old" });
  }
  await attaching;
  expect(store().notice).toBeNull();
  await finishB(backend, opens);
});

test("an attach asked for while a project replaces the session does nothing", async () => {
  useCanStore.setState({ nets: [net("n1", "disconnected")] });
  const backend = openByHand();
  const opens = [store().loadProject("/b")];
  await backend.reply("load_project /b", projectB);
  const attaching = attach("n1", "/old.sym");
  await settle();
  expect(backend.waiting()).toEqual(["reset_session"]);
  await finishB(backend, opens);
  await attaching;
  expect(backend.waiting()).toEqual([]);
  expect(store().notice).toBeNull();
});

test("an attach goes on if the project that made it wait can't replace the session", async () => {
  useCanStore.setState({ nets: [net("n1", "disconnected")] });
  const backend = openByHand();
  const opening = store().loadProject("/b");
  await backend.reply("load_project /b", projectB);
  const attaching = attach("n1", "/old.sym");
  await backend.reply("reset_session", new Error("busy"));
  await opening;
  await backend.reply("load_dbc /old.sym");
  await backend.reply("get_message_names n1", { "1": "Old" });
  await attaching;
  expect(store().nets[0].symbolFilePath).toBe("/old.sym");
  expect(store().notice?.text).toBe("Couldn't open the project: busy");
});

test("an attach to a new project's net waits for that project's own symbols", async () => {
  const backend = openByHand();
  const opens = [store().loadProject("/b")];
  await backend.reply("load_project /b", projectB);
  await backend.reply("reset_session");
  const attaching = attach("n1", "/mine.sym");
  await settle();
  expect(backend.waiting()).toEqual(["load_dbc /b1.sym"]);
  await backend.reply("load_dbc /b1.sym");
  await backend.reply("get_message_names n1", { "2": "FromB" });
  await Promise.all(opens);
  await backend.reply("load_dbc /mine.sym");
  await backend.reply("get_message_names n1", { "3": "Mine" });
  await attaching;
  expect(store().nets[0].symbolFilePath).toBe("/mine.sym");
  expect(store().messageNames.get("n1")).toEqual(new Map([[3, "Mine"]]));
});

test("a failed attach keeps the notice of a newer project that can't be read", async () => {
  useCanStore.setState({ nets: [net("n1", "disconnected")] });
  const backend = openByHand();
  const attaching = attach("n1", "/old.sym");
  await settle();
  const opens = [store().loadProject("/b")];
  await backend.reply("load_project /b", projectB);
  opens.push(store().loadProject("/c"));
  await backend.reply("load_project /c", new Error(TOO_NEW));
  await backend.reply("load_dbc /old.sym", new Error("line 3"));
  await attaching;
  expect(store().notice?.text).toBe(TOO_NEW);
  store().setNotice(null);
  await finishB(backend, opens);
});

test("a file chosen after another project was opened is not attached to it", async () => {
  useCanStore.setState({ nets: [net("n1", "disconnected")] });
  const backend = openByHand();
  let choose!: (filePath: string) => void;
  const attaching = store().attachSymbolFile("n1", () => new Promise((r) => (choose = r)));
  await settle();
  const opens = [store().loadProject("/b")];
  await backend.reply("load_project /b", projectB);
  await finishB(backend, opens);

  choose("/old.sym");
  await attaching;
  expect(backend.waiting()).toEqual([]);
  expect(store().nets[0].symbolFilePath).toBe("/b1.sym");
  expect(store().notice).toBeNull();
});

test("choosing no file changes nothing", async () => {
  useCanStore.setState({ nets: [net("a")] });
  await store().attachSymbolFile("a", async () => null);
  expect(invoke).not.toHaveBeenCalled();
});

test("a failed attach is reported if the project waiting for it can't replace the session", async () => {
  useCanStore.setState({ nets: [net("n1", "disconnected"), net("n2", "disconnected")] });
  const backend = openByHand();
  const attaching = attach("n1", "/old.sym");
  await settle();
  const opening = store().loadProject("/b");
  await backend.reply("load_project /b", projectB);
  await backend.reply("load_dbc /old.sym", new Error("line 3"));
  await attaching;
  await backend.reply("reset_session", new Error("busy"));
  await opening;
  const openError = "Couldn't open the project: busy";
  expect(store().notice).toMatchObject({
    kind: "error",
    text: `${openError}\nCouldn't load symbol file old.sym for n1: line 3`,
  });

  // Putting the symbols right says nothing about the project.
  answer({ get_message_names: {} });
  await attach("n1", "/good.sym");
  expect(store().notice).toEqual({ kind: "error", text: openError });
});

test("a failed attach stays reported when a project can't be read afterwards", async () => {
  useCanStore.setState({ nets: [net("n1", "disconnected")] });
  answer({ load_dbc: new Error("line 3"), load_project: new Error(TOO_NEW) });
  await attach("n1", "/old.sym");
  await store().loadProject("/c");
  expect(store().notice?.text).toBe(
    `${TOO_NEW}\nCouldn't load symbol file old.sym for n1: line 3`
  );
});

test("a replaced session's symbol failures go, and a newer project's failure stays", async () => {
  useCanStore.setState({ nets: [net("n1", "disconnected")] });
  const backend = openByHand();
  const attaching = attach("n1", "/old.sym");
  await settle();
  await backend.reply("load_dbc /old.sym", new Error("line 3"));
  await attaching;
  const opens = [store().loadProject("/b")];
  await backend.reply("load_project /b", projectB);
  opens.push(store().loadProject("/c"));
  await backend.reply("load_project /c", new Error(TOO_NEW));
  expect(store().notice?.text).toContain("old.sym");
  await backend.reply("reset_session");
  expect(store().notice).toEqual({ kind: "error", text: TOO_NEW });
  store().setNotice(null);
  await backend.reply("load_dbc /b1.sym");
  await backend.reply("get_message_names n1", {});
  await Promise.all(opens);
});

// --- Filters ---

test("filters reach every net with the chosen AND or OR", async () => {
  useCanStore.setState({ nets: [net("a"), net("b", "disconnected")] });
  store().setFilters([
    { type: "idExact", idExact: 5 },
    { type: "direction", rx: true },
  ]);
  const rules = [{ IdExact: 5 }, { Direction: { rx: true, tx: false } }];
  const sent = (logic: string) =>
    ["a", "b"].map((channelId) => [
      "set_advanced_filter",
      { channelId, filter: { rules, logic } },
    ]);

  store().applyFilters();
  expect(invoke.mock.calls).toEqual(sent("And"));

  invoke.mockClear();
  store().setFilterLogic("or");
  // Another tab or the setup screen doesn't forget it.
  store().setViewTab("plot");
  store().setViewTab("monitor");
  store().applyFilters();
  expect(invoke.mock.calls).toEqual(sent("Or"));
});

test("a net the backend doesn't know yet doesn't make applying filters fail", async () => {
  useCanStore.setState({ nets: [net("a", "disconnected")] });
  answer({ set_advanced_filter: new Error("Channel a not found") });
  store().applyFilters();
  await settle();
  expect(store().notice).toBeNull();
});

test("addNet takes a device and bitrate, and never connects", () => {
  const id = store().addNet({ assignedDeviceId: "pcan0", bitrate: 250000 });
  expect(store().nets).toMatchObject([
    { id, assignedDeviceId: "pcan0", bitrate: 250000, connectionStatus: "disconnected" },
  ]);
  expect(store().activeNetId).toBe(id);
  expect(callsTo("connect_channel")).toHaveLength(0);
});

test("addNet without values keeps the defaults", () => {
  store().addNet();
  expect(store().nets).toMatchObject([
    { name: "Net 1", assignedDeviceId: null, bitrate: 500000, connectionStatus: "disconnected" },
  ]);
});

test("going offline disconnects every net and stops playback", async () => {
  await store().initializeBackend();
  useCanStore.setState({
    nets: [net("a"), net("b", "connecting"), net("c", "error"), net("d", "disconnected")],
    playbackState: "playing",
  });
  listeners.get("went-offline")!({ payload: null });
  expect(store().nets.map((n) => n.connectionStatus)).toEqual(Array(4).fill("disconnected"));
  expect(store().playbackState).toBe("stopped");
});

test("a refused recording is shown and changes nothing", async () => {
  const refusal = "Recording can't start while bootCAN is being updated.";
  invoke.mockImplementation(async (name) => {
    if (name === "start_trace") throw refusal;
  });
  useCanStore.setState({ playbackState: "playing", traceFrameCount: 3 });
  await store().toggleRecording();
  expect(store().notice).toEqual({ kind: "error", text: refusal });
  expect(store()).toMatchObject({ isRecording: false, traceFrameCount: 3 });
  // Playback was stopped to make room for the recording.
  expect(store().playbackState).toBe("stopped");
});
