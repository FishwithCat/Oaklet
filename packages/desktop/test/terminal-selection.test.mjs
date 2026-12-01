import assert from "node:assert/strict";
import test from "node:test";
import { selectionRect } from "../src/features/terminal/terminal-selection.ts";

const screen = { left: 12, top: 30, width: 640, height: 400 };

test("anchors a single row using buffer columns and the scrollback offset", () => {
  const range = { start: { x: 4, y: 105 }, end: { x: 12, y: 105 } };
  assert.deepEqual(selectionRect(range, 100, 80, 20, screen), {
    left: 44,
    right: 108,
    top: 130,
    bottom: 150,
  });
});

test("clips wrapped selections to the visible grid and excludes the end column", () => {
  const range = { start: { x: 70, y: 99 }, end: { x: 0, y: 101 } };
  assert.deepEqual(selectionRect(range, 100, 80, 20, screen), {
    left: 12,
    right: 652,
    top: 30,
    bottom: 50,
  });
  assert.equal(selectionRect(range, 101, 80, 20, screen), undefined);
  assert.equal(selectionRect(range, 70, 80, 20, screen), undefined);
});
