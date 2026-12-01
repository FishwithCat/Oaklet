import type { IBufferRange } from "@xterm/xterm";

/** Map xterm's buffer selection to the visible grid, independent of its renderer. */
export function selectionRect(
  { start, end }: IBufferRange,
  viewportY: number,
  cols: number,
  rows: number,
  screen: Pick<DOMRect, "left" | "top" | "width" | "height">,
) {
  if (!screen.width || !screen.height) return;

  let left = cols;
  let right = 0;
  let top = rows;
  let bottom = 0;
  const firstRow = Math.max(start.y, viewportY);
  const lastRow = Math.min(end.y, viewportY + rows - 1);
  for (let row = firstRow; row <= lastRow; row++) {
    const firstCol = row === start.y ? start.x : 0;
    const endCol = row === end.y ? end.x : cols;
    if (firstCol >= endCol) continue;
    left = Math.min(left, firstCol);
    right = Math.max(right, endCol);
    top = Math.min(top, row - viewportY);
    bottom = row - viewportY + 1;
  }
  if (top >= bottom) return;

  const cellWidth = screen.width / cols;
  const cellHeight = screen.height / rows;
  return {
    left: screen.left + left * cellWidth,
    right: screen.left + right * cellWidth,
    top: screen.top + top * cellHeight,
    bottom: screen.top + bottom * cellHeight,
  };
}
