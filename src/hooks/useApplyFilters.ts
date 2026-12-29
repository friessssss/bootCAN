import { useEffect, useRef } from "react";
import { useCanStore } from "../stores/canStore";

/**
 * Keeps the filters of every net up to date. For the app itself: a panel comes
 * and goes with its tab, and must not change the filters by doing so.
 */
export function useApplyFilters() {
  const rulesKey = useCanStore((s) =>
    JSON.stringify({ filters: s.filters, logic: s.filterLogic })
  );
  // Reapply when a net (re)connects, not just when rules change
  const netKey = useCanStore((s) =>
    s.nets.map((n) => `${n.id}:${n.connectionStatus}`).join(",")
  );
  const applyFilters = useCanStore((s) => s.applyFilters);

  // The receive list is only reset when the RULES change — never on net
  // connect/disconnect (disconnecting must not clear received messages).
  const prevRulesKey = useRef(rulesKey);
  const pendingReset = useRef(false);

  // Auto-apply: debounce rule edits, push to every net, and reset the
  // aggregated receive list so the effect of the filter is visible immediately.
  useEffect(() => {
    if (prevRulesKey.current !== rulesKey) {
      prevRulesKey.current = rulesKey;
      pendingReset.current = true;
    }

    const timer = setTimeout(() => {
      applyFilters();
      if (pendingReset.current) {
        pendingReset.current = false;
        useCanStore.setState({
          monitorMessages: new Map(),
          expandedRows: new Set(),
        });
      }
    }, 300);

    return () => clearTimeout(timer);
  }, [rulesKey, netKey, applyFilters]);
}
