import { expect, test } from "vitest";
import { isReloadKey, isTextField, spaceMaySend, type FocusedElement } from "./keyboard";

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
