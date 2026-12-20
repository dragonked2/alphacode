export interface CatalogWindow {
  firstRow: number;
  lastRow: number;
  firstIndex: number;
  lastIndex: number;
  rowCount: number;
}

export function getCatalogWindow(
  itemCount: number,
  columns: number,
  scrollTop: number,
  viewportHeight: number,
  rowHeight: number,
  gap: number,
  overscanRows = 1,
): CatalogWindow {
  const safeColumns = Math.max(1, Math.floor(columns));
  const rowCount = Math.ceil(Math.max(0, itemCount) / safeColumns);
  const stride = Math.max(1, rowHeight + gap);
  const top = Math.max(0, scrollTop);
  const firstRow = Math.max(0, Math.floor(top / stride) - overscanRows);
  const lastRow = Math.min(rowCount, Math.ceil((top + Math.max(0, viewportHeight)) / stride) + overscanRows);
  return {
    firstRow,
    lastRow,
    firstIndex: firstRow * safeColumns,
    lastIndex: Math.max(firstRow * safeColumns, lastRow * safeColumns),
    rowCount,
  };
}
