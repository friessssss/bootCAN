import { expect, test } from "vitest";
import {
  followInput,
  isReloadKey,
  isTextField,
  spaceAction,
  spaceMaySend,
  type FocusedElement,
} from "./keyboard";

/** An element inside `parentElement`, or inside the page. */
function element(
  tagName: string,
  attributes: Record<string, string> = {},
  parentElement: FocusedElement | null = { tagName: "BODY", getAttribute: () => null, parentElement: null }
): FocusedElement {
  return {
    tagName,
    parentElement,
    isContentEditable: "contenteditable" in attributes,
    getAttribute: (name) => attributes[name] ?? null,
  };
}
const transmitList = element("DIV", { "data-transmit-list": "", tabindex: "0" });

test("Space sends when no control has the focus", () => {
  // Nothing, the page itself, and a plain part of it
  expect(spaceMaySend(null)).toBe(true);
  expect(spaceMaySend(element("BODY", {}, null))).toBe(true);
  expect(spaceMaySend(element("DIV"))).toBe(true);
  expect(spaceMaySend(element("SECTION", { tabindex: "-1", role: "status" }))).toBe(true);
});

test("Space sends from the transmit list and its rows", () => {
  expect(spaceMaySend(transmitList)).toBe(true);
  expect(spaceMaySend(element("TR", {}, transmitList))).toBe(true);
});

test.each<[string, FocusedElement]>([
  ["a button", element("BUTTON")],
  ["a symbol in a button", element("SPAN", {}, element("BUTTON"))],
  ["a link", element("A", { href: "#" })],
  ["a button used as a link", element("BUTTON", { role: "link" })],
  ["a list to choose from", element("SELECT")],
  ["a check box", element("INPUT", { type: "checkbox" })],
  ["a slider", element("INPUT", { type: "range" })],
  ["text being typed", element("TEXTAREA")],
  ["editable text", element("DIV", { contenteditable: "true" })],
  ["something that acts as a control", element("DIV", { role: "slider" })],
  ["another list with keys of its own", element("DIV", { tabindex: "0" })],
  ["a button in the transmit list, such as Delete", element("BUTTON", {}, transmitList)],
])("Space on %s never sends", (_, focused) => {
  expect(spaceMaySend(focused)).toBe(false);
});

/**
 * A page whose events are given by hand. `space` presses Space while `focused`
 * has the focus, which is the body unless a test says otherwise.
 */
function page() {
  const handlers = new Map<string, (e: object) => void>();
  const input = followInput({
    addEventListener: (name: string, handler: (e: object) => void) => handlers.set(name, handler),
  } as unknown as Window);
  const send = (name: string, event: object = {}) => handlers.get(name)!(event);
  return {
    press: (target: unknown) => send("pointerdown", { target }),
    focus: (target: unknown) => send("focusin", { target }),
    key: (key: string) => send("keydown", { key }),
    leave: () => send("blur"),
    space: (focused = body, repeat = false) => {
      send("keydown", { key: " ", code: "Space", repeat });
      return spaceAction({ code: "Space", repeat }, focused, input.lastUsed());
    },
  };
}
const body = element("BODY", {}, null);
const listRow = element("TR", {}, transmitList);
const button = element("BUTTON");

test("a new page and a pressed row let Space send", () => {
  const { press, focus, space } = page();
  expect(space()).toBe("send");
  press(listRow);
  expect(space()).toBe("send");
  focus(transmitList);
  expect(space(transmitList)).toBe("send");
});

// On a Mac a click doesn't focus the button, so the focus says nothing about it.
test.each<[string, FocusedElement]>([
  ["a button", button],
  ["the icon in a button", element("path", {}, element("svg", {}, button))],
  ["a list to choose from", element("SELECT")],
  ["another list", element("TD", {}, element("DIV", { tabindex: "0" }))],
  ["a button in the transmit list", element("BUTTON", {}, listRow)],
])("after a press on %s Space never sends, until a row is pressed", (_, control) => {
  const { press, space } = page();
  press(listRow);
  press(control);
  expect(space()).toBe("none");
  // Even if the list kept the focus
  expect(space(transmitList)).toBe("none");
  press(listRow);
  expect(space()).toBe("send");
});

test("a pressed control counts after it is gone", () => {
  const { press, space } = page();
  const closing = { ...button, parentElement: element("DIV", { role: "dialog" }) };
  press(closing);
  Object.assign(closing, { parentElement: null, tagName: "DIV" });
  expect(space()).toBe("none");
});

// Such as a net's card or the space around a dialog: a click on them does
// something, but nothing about the element says so.
test.each<[string, unknown]>([
  ["a plain part of the page that takes clicks", element("DIV")],
  ["text in it", element("SPAN", {}, element("DIV"))],
  ["the space around a dialog", element("DIV", { class: "fixed inset-0" })],
  ["the page itself", body],
  ["something that is no element", {}],
])("after a press on %s Space never sends, until a row is pressed", (_, target) => {
  const { press, focus, space } = page();
  press(listRow);
  press(target);
  // Even if the list gets the focus back, as when a dialog closes
  focus(transmitList);
  expect(space(transmitList)).toBe("none");
  expect(space()).toBe("none");
  press(listRow);
  expect(space()).toBe("send");
});

test("a focus on a plain part of the page changes nothing", () => {
  const { press, focus, key, space } = page();
  press(listRow);
  key("Tab");
  focus(element("DIV", { tabindex: "-1" }));
  expect(space()).toBe("send");
  press(button);
  key("Tab");
  focus(element("DIV", { tabindex: "-1" }));
  expect(space()).toBe("none");
});

test("moving the focus into the list with the keyboard lets Space send again", () => {
  const { press, focus, key, space } = page();
  press(button);
  key("Tab");
  focus(transmitList);
  expect(space(transmitList)).toBe("send");
});

test("a focus the user didn't move into the list changes nothing", () => {
  const { press, focus, key, leave, space } = page();
  // The press on Delete focuses the list around it.
  press(element("BUTTON", {}, listRow));
  focus(transmitList);
  expect(space(transmitList)).toBe("none");
  // The window comes back, and the list gets back the focus it kept.
  press(button);
  key("Meta");
  leave();
  focus(transmitList);
  expect(space(transmitList)).toBe("none");
});

test("a control that had the focus counts after it is gone", () => {
  const { press, focus, key, space } = page();
  press(listRow);
  key("Tab");
  focus(button);
  expect(space()).toBe("none");
});

test("holding Space down sends once, and doesn't scroll the list", () => {
  const { press, space } = page();
  press(listRow);
  expect(space(transmitList)).toBe("send");
  expect(space(transmitList, true)).toBe("ignore");
  press(button);
  expect(space(body, true)).toBe("none");
});

test("only Space sends", () => {
  expect(spaceAction({ code: "Enter", repeat: false }, null, null)).toBe("none");
});

test("reload keys", () => {
  const key = (key: string, held = {}) =>
    isReloadKey({ key, ctrlKey: false, metaKey: false, ...held });
  expect(key("F5")).toBe(true);
  expect(key("r", { ctrlKey: true })).toBe(true);
  expect(key("R", { ctrlKey: true })).toBe(true);
  expect(key("r", { metaKey: true })).toBe(true);
  expect(key("r")).toBe(false);
  expect(key("c", { ctrlKey: true })).toBe(false);
});

test("only text fields keep their context menu", () => {
  expect(isTextField(element("INPUT"))).toBe(true);
  expect(isTextField(element("DIV"))).toBe(false);
});
