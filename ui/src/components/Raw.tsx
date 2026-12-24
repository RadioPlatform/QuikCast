import { ChevronRight } from "lucide-react";
import type { ReactNode } from "react";
import { DASH, dateTime, duration, label } from "../lib/format";

type Fields = Record<string, unknown>;
const isGroup = (value: unknown): value is Fields =>
  typeof value === "object" && value !== null && !Array.isArray(value);

function text(key: string, value: unknown): ReactNode {
  if (value === null || value === undefined || value === "") return DASH;
  if (typeof value === "boolean") return value ? "Yes" : "No";
  if (Array.isArray(value))
    return value.length ? (
      <ul className="tags">
        {value.map((item) => (
          <li key={String(item)}>{String(item)}</li>
        ))}
      </ul>
    ) : (
      "None"
    );
  // The exact number stays one hover away from the readable one.
  if (/_at$/.test(key) && Number(value) > 1e11)
    return <span title={value + " ms"}>{dateTime(Number(value))}</span>;
  if (/_ms$/.test(key))
    return <span title={value + " ms"}>{duration(value as number)}</span>;
  return String(value);
}

/** Every field the server reported, exactly, for when the summary is not enough. */
export function Raw({ data }: { data: Fields }) {
  const fields = Object.entries(data);
  const simple = fields.filter(
    ([, value]) => !isGroup(value) || !Object.keys(value).length,
  );
  const groups = fields.filter(
    (field): field is [string, Fields] =>
      isGroup(field[1]) && Object.keys(field[1]).length > 0,
  );
  return (
    <>
      {simple.length > 0 && (
        <dl className="properties raw">
          {simple.map(([key, value]) => (
            <div key={key}>
              <dt>{label(key.replace(/_ms$/, ""))}</dt>
              <dd>{isGroup(value) ? "None" : text(key, value)}</dd>
            </div>
          ))}
        </dl>
      )}
      {groups.map(([key, value]) => (
        <section key={key} className="raw-group">
          <h3>{label(key)}</h3>
          <Raw data={value} />
        </section>
      ))}
    </>
  );
}

export function Details({
  title,
  children,
}: {
  title: string;
  children: ReactNode;
}) {
  return (
    <details className="details">
      <summary>
        <ChevronRight aria-hidden="true" />
        {title}
      </summary>
      <div className="details-body">{children}</div>
    </details>
  );
}
