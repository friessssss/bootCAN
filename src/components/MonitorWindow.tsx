import { useEffect } from "react";
import { followInput, spaceAction } from "../keyboard";
import { useCanStore } from "../stores/canStore";
import { ReceiveList } from "./ReceiveList";
import { TraceList } from "./TraceList";
import { TransmitTable } from "./TransmitTable";
import { Splitter } from "./Splitter";

/** From the start: a press can come before this window is shown. */
const input = followInput(window);

/**
 * PCX7-style combined window: receive list (or trace) on top, full-width
 * transmit table below, separated by a draggable splitter.
 * Spacebar sends the selected transmit row once, unless a control has the
 * focus or was used last, or the last press was outside the transmit list.
 */
export function MonitorWindow() {
  const viewMode = useCanStore((s) => s.viewMode);
  const selectedTransmitRowId = useCanStore((s) => s.selectedTransmitRowId);
  const sendTransmitRowOnce = useCanStore((s) => s.sendTransmitRowOnce);

  useEffect(() => {
    const handler = (e: KeyboardEvent) => {
      const focused = document.activeElement as HTMLElement | null;
      const action = spaceAction(e, focused, input.lastUsed());
      if (action === "none") return;
      if (document.querySelector('[role="dialog"], .fixed.inset-0')) return;
      if (selectedTransmitRowId) {
        e.preventDefault();
        if (action === "send") sendTransmitRowOnce(selectedTransmitRowId);
      }
    };
    window.addEventListener("keydown", handler);
    return () => window.removeEventListener("keydown", handler);
  }, [selectedTransmitRowId, sendTransmitRowOnce]);

  return (
    <Splitter
      storageKey="monitor-split"
      defaultPercent={62}
      top={viewMode === "monitor" ? <ReceiveList /> : <TraceList />}
      bottom={<TransmitTable />}
    />
  );
}
