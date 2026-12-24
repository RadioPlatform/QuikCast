import { ArrowDown, ArrowUp } from "lucide-react";
import { useState, type ReactNode } from "react";
import { cx } from "./bits";

export interface Column<T> {
  name: string;
  cell: (row: T) => ReactNode;
  /** Makes the column sortable. Numbers start with the largest. */
  sort?: (row: T) => string | number;
  /** "number" aligns right; "end" holds row actions; "wide" takes the spare width. */
  kind?: "number" | "end" | "wide";
  /** Leaves the table when there is no room: "low" goes first, then "mid". */
  priority?: "low" | "mid";
}

export function Table<T>({
  label,
  columns,
  rows,
  id,
  empty,
  muted,
  dense = false,
}: {
  label: string;
  columns: Column<T>[];
  rows: T[];
  id: (row: T) => string;
  empty: ReactNode;
  muted?: (row: T) => boolean;
  /** Shorter rows, for tables whose rows are one line. */
  dense?: boolean;
}) {
  const [order, setOrder] = useState<{ name: string; down: boolean }>();
  const by = columns.find((column) => column.name === order?.name)?.sort;
  const sorted = by
    ? rows.toSorted((a, b) => {
        const [x, y] = [by(a), by(b)];
        const result =
          typeof x === "number" && typeof y === "number"
            ? x - y
            : String(x).localeCompare(String(y), undefined, { numeric: true });
        return order?.down ? -result : result;
      })
    : rows;
  if (!rows.length) return <div className="table-empty">{empty}</div>;
  const classes = (column: Column<T>) =>
    cx(
      column.kind && "is-" + column.kind,
      column.priority && "priority-" + column.priority,
    );
  return (
    <div className="table-wrap">
      <table aria-label={label} className={cx(dense && "is-dense")}>
        <thead>
          <tr>
            {columns.map((column) => {
              const active = order?.name === column.name;
              const Arrow = order?.down ? ArrowDown : ArrowUp;
              return (
                <th
                  key={column.name}
                  scope="col"
                  className={classes(column)}
                  aria-sort={
                    active
                      ? order.down
                        ? "descending"
                        : "ascending"
                      : undefined
                  }
                >
                  {column.sort ? (
                    <button
                      type="button"
                      onClick={() =>
                        setOrder({
                          name: column.name,
                          down: active ? !order.down : column.kind === "number",
                        })
                      }
                    >
                      {column.name}
                      {active && <Arrow aria-hidden="true" />}
                    </button>
                  ) : column.kind === "end" ? (
                    <span className="sr-only">{column.name}</span>
                  ) : (
                    column.name
                  )}
                </th>
              );
            })}
          </tr>
        </thead>
        <tbody>
          {sorted.map((row) => (
            <tr key={id(row)} className={cx(muted?.(row) && "is-muted")}>
              {columns.map((column) => (
                <td key={column.name} className={classes(column)}>
                  {column.cell(row)}
                </td>
              ))}
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

/** Two lines in one cell; both shorten with an ellipsis and keep a tooltip. */
export function Lines({
  first,
  second,
}: {
  first: ReactNode;
  second?: ReactNode;
}) {
  const tip = (node: ReactNode) =>
    typeof node === "string" ? node : undefined;
  return (
    <span className="lines">
      <span title={tip(first)}>{first}</span>
      {second && <small title={tip(second)}>{second}</small>}
    </span>
  );
}
