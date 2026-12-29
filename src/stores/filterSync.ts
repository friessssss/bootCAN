import { useCanStore } from "./canStore";

const DELAY_MS = 300;

/**
 * Sends the filters to every net after the rules or a net's connection change,
 * until the returned function is called. For the app itself and not for a
 * panel: panels and screens come and go, and must not change the filters by
 * doing so.
 */
export function keepFiltersApplied(): () => void {
  const read = () => {
    const { filters, filterLogic, nets } = useCanStore.getState();
    return {
      rules: JSON.stringify({ filters, filterLogic }),
      nets: nets.map((n) => `${n.id}:${n.connectionStatus}`).join(","),
    };
  };
  let last = read();
  let rulesChanged = false;
  let timer: ReturnType<typeof setTimeout>;

  // Waits for the end of an edit.
  const schedule = () => {
    clearTimeout(timer);
    timer = setTimeout(() => {
      useCanStore.getState().applyFilters();
      // Shows the effect of new rules at once. Connecting or disconnecting must
      // not clear the received messages.
      if (rulesChanged) {
        rulesChanged = false;
        useCanStore.setState({ monitorMessages: new Map(), expandedRows: new Set() });
      }
    }, DELAY_MS);
  };
  schedule();

  const unsubscribe = useCanStore.subscribe((now, before) => {
    // Received messages change the store many times a second.
    if (
      now.filters === before.filters &&
      now.filterLogic === before.filterLogic &&
      now.nets === before.nets
    ) {
      return;
    }
    const next = read();
    if (next.rules === last.rules && next.nets === last.nets) return;
    rulesChanged ||= next.rules !== last.rules;
    last = next;
    schedule();
  });
  return () => {
    clearTimeout(timer);
    unsubscribe();
  };
}
