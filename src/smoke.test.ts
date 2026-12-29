import { expect, test } from "vitest";
import { traceBuses } from "./stores/canStore";

test("traceBuses returns no buses when there are no nets", () => {
  expect(traceBuses([])).toEqual([]);
});
