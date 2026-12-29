import { afterEach, beforeEach, expect, test, vi } from "vitest";
import type { ConnectionStatus, Net, TransmitRow } from "../types/can";

const { invoke, listeners } = vi.hoisted(() => ({
  invoke: vi.fn<(command: string, args?: Record<string, unknown>) => Promise<unknown>>(),
  listeners: new Map<string, (event: { payload: unknown }) => void>(),
}));

vi.mock("@tauri-apps/api/core", () => ({ invoke }));
vi.mock("@tauri-apps/api/event", () => ({
  listen: async (name: string, handler: (event: { payload: unknown }) => void) => {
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
