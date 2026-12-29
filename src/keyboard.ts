/** The parts of an element that decide whether it takes keys for itself. */
export interface FocusedElement {
  tagName: string;
  isContentEditable?: boolean;
  getAttribute: (name: string) => string | null;
  parentElement: FocusedElement | null;
}

const CONTROL_TAGS = new Set([
  "A",
  "AUDIO",
  "BUTTON",
  "IFRAME",
  "INPUT",
  "LABEL",
  "OPTION",
  "SELECT",
  "SUMMARY",
  "TEXTAREA",
  "VIDEO",
]);
/** Roles that only describe a part of the page. Any other one is a control. */
const PASSIVE_ROLES = new Set([
  "alert",
  "document",
  "group",
  "img",
  "main",
  "none",
  "presentation",
  "region",
  "status",
]);

/** Marks the transmit list, the one place that can have the focus and still send. */
export const TRANSMIT_LIST_ATTRIBUTE = "data-transmit-list";

function isControl(element: FocusedElement): boolean {
  if (CONTROL_TAGS.has(element.tagName.toUpperCase()) || element.isContentEditable) return true;
  const role = element.getAttribute("role");
  if (role !== null && !PASSIVE_ROLES.has(role)) return true;
  const tabIndex = element.getAttribute("tabindex");
  return tabIndex !== null && Number(tabIndex) >= 0;
}

/**
 * Whether Space may send the selected transmit row while `focused` has the
 * focus. A key meant for a button or another control must never put a message
 * on the bus.
 */
export function spaceMaySend(focused: FocusedElement | null): boolean {
  for (let element = focused; element; element = element.parentElement) {
    if (element.getAttribute(TRANSMIT_LIST_ATTRIBUTE) !== null) return true;
    if (isControl(element)) return false;
  }
  return true;
}

/** The keys that reload the page in a browser: F5 and Ctrl or Command with R. */
export function isReloadKey(e: Pick<KeyboardEvent, "key" | "ctrlKey" | "metaKey">): boolean {
  return e.key === "F5" || ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "r");
}

/** Whether the element has a context menu worth keeping: cut, copy and paste. */
export function isTextField(element: FocusedElement): boolean {
  return ["INPUT", "TEXTAREA"].includes(element.tagName) || !!element.isContentEditable;
}
