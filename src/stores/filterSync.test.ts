import { afterEach, beforeEach, expect, test, vi } from "vitest";
import type { ConnectionStatus, MonitorEntry, Net } from "../types/can";

const { invoke } = vi.hoisted(() => ({
  invoke: vi.fn<(command: string, args?: Record<string, unknown>) => Promise<unknown>>(),
}));
vi.mock("@tauri-apps/api/core", () => ({ invoke }));
vi.mock("@tauri-apps/api/event", () => ({ listen: async () => () => {} }));
vi.mock("@tauri-apps/plugin-shell", () => ({ open: async () => {} }));

import { useCanStore } from "./canStore";
import { keepFiltersApplied } from "./filterSync";
import { useSetupStore } from "./setupStore";

const initial = useCanStore.getState();
const can = () => useCanStore.getState();
const RULE = { type: "idExact", idExact: 5 };
const net = (connectionStatus: ConnectionStatus): Net => ({
  id: "a",
  name: "a",
  bitrate: 500000,
  assignedDeviceId: "vcan0",
  symbolFilePath: null,
  connectionStatus,
});
/** Waits long enough for the filters, and returns how often they were sent. */
async function sent() {
  await vi.advanceTimersByTimeAsync(300);
  const count = invoke.mock.calls.filter(([name]) => name === "set_advanced_filter").length;
  invoke.mockClear();
  return count;
}
let stop: () => void;

beforeEach(async () => {
  vi.useFakeTimers();
  invoke.mockReset();
  invoke.mockResolvedValue(undefined);
  useCanStore.setState(
    {
      ...initial,
      nets: [net("connected")],
      filters: [RULE],
      monitorMessages: new Map([["a-1-rx", {} as MonitorEntry]]),
    },
    true
  );
  useSetupStore.setState({ screen: "main" });
  stop = keepFiltersApplied();
  expect(await sent()).toBe(1);
});
afterEach(() => {
  stop();
  vi.useRealTimers();
});

test("opening and closing setup sends no filter again", async () => {
  useSetupStore.getState().openScreen();
  expect(await sent()).toBe(0);
  await useSetupStore.getState().finish();
  expect(await sent()).toBe(0);
  expect(can().monitorMessages.size).toBe(1);
});

test("switching tabs, new messages and renaming a net send no filter", async () => {
  can().setViewTab("plot");
  can().setViewMode("trace");
  useCanStore.setState({ monitorMessages: new Map([["a-2-rx", {} as MonitorEntry]]) });
  can().updateNet("a", { name: "Engine" });
  can().setFilters([{ ...RULE }]);
  expect(await sent()).toBe(0);
  expect(can().monitorMessages.size).toBe(1);
});

test("new rules are sent once after an edit, and clear the list", async () => {
  can().setFilters([]);
  await vi.advanceTimersByTimeAsync(200);
  can().setFilterLogic("or");
  await vi.advanceTimersByTimeAsync(200);
  expect(invoke).not.toHaveBeenCalled();
  expect(can().monitorMessages.size).toBe(1);
  expect(await sent()).toBe(1);
  expect(can().monitorMessages.size).toBe(0);
});

test("a net that connects gets the filters and keeps the list", async () => {
  useCanStore.setState({ nets: [net("disconnected")] });
  await sent();
  useCanStore.setState({ nets: [net("connected")] });
  expect(await sent()).toBe(1);
  expect(can().monitorMessages.size).toBe(1);
});

test("nothing is sent after it is stopped", async () => {
  can().setFilters([]);
  stop();
  can().setFilterLogic("or");
  expect(await sent()).toBe(0);
});
