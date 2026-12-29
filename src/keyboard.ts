/** The parts of an element that decide whether it takes keys for itself. */
export interface FocusedElement {
  tagName: string;
  isContentEditable?: boolean;
  getAttribute: (name: string) => string | null;
  parentElement: FocusedElement | null;
}

/** Whether a dialog or an open list covers the page. */
export function isDialogOpen(): boolean {
  return document.querySelector('[role="dialog"], .fixed.inset-0') !== null;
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

/** What an element means for Space. Null for a plain part of the page. */
export type SpaceTarget = "transmitList" | "control" | null;

/** A button in the transmit list is a control: it has a use of its own. */
function spaceTarget(element: FocusedElement | null): SpaceTarget {
  for (let e = element; e; e = e.parentElement) {
    if (e.getAttribute(TRANSMIT_LIST_ATTRIBUTE) !== null) return "transmitList";
    if (isControl(e)) return "control";
  }
  return null;
}

/**
 * Whether Space may send the selected transmit row while `focused` has the
 * focus. A key meant for a button or another control must never put a message
 * on the bus. `lastUsed` is needed because a click on a Mac doesn't focus the
 * button, and because a control can be gone by the time Space is pressed.
 */
export function spaceMaySend(
  focused: FocusedElement | null,
  lastUsed: SpaceTarget = null
): boolean {
  return spaceTarget(focused) !== "control" && lastUsed !== "control";
}

/**
 * What to do with a key: send the selected row, ignore it because Space is
 * being held down and has sent already, or leave it to the page.
 */
export function spaceAction(
  key: Pick<KeyboardEvent, "code" | "repeat">,
  focused: FocusedElement | null,
  lastUsed: SpaceTarget
): "send" | "ignore" | "none" {
  if (key.code !== "Space" || !spaceMaySend(focused, lastUsed)) return "none";
  return key.repeat ? "ignore" : "send";
}

/**
 * Follows where the user last pressed or moved the focus: the transmit list or
 * a control. Decided at once, so it still counts when the element is gone.
 * A press anywhere outside the list counts as a control: parts of the page that
 * take clicks, such as a net's card, can't always be told from plain ones.
 */
export function followInput(page: Pick<Window, "addEventListener">): {
  lastUsed: () => SpaceTarget;
} {
  let lastUsed: SpaceTarget = null;
  // The list also gets the focus from a press on a button in it, and again when
  // the window comes back. Only a move with the keyboard says something new.
  let movedByKey = true;
  const targetOf = ({ target }: Event) =>
    target && "getAttribute" in target ? spaceTarget(target as HTMLElement) : null;

  page.addEventListener(
    "pointerdown",
    (e) => {
      movedByKey = false;
      lastUsed = targetOf(e) ?? "control";
    },
    true
  );
  page.addEventListener(
    "focusin",
    (e) => {
      const target = targetOf(e);
      if (target === "control" || movedByKey) lastUsed = target ?? lastUsed;
    },
    true
  );
  page.addEventListener("keydown", () => (movedByKey = true), true);
  // Not capturing, or it would also hear every element that loses the focus.
  page.addEventListener("blur", () => (movedByKey = false));
  return { lastUsed: () => lastUsed };
}

/** The keys that reload the page in a browser: F5 and Ctrl or Command with R. */
export function isReloadKey(e: Pick<KeyboardEvent, "key" | "ctrlKey" | "metaKey">): boolean {
  return e.key === "F5" || ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "r");
}

/** Whether the element has a context menu worth keeping: cut, copy and paste. */
export function isTextField(element: FocusedElement): boolean {
  return ["INPUT", "TEXTAREA"].includes(element.tagName) || !!element.isContentEditable;
}
