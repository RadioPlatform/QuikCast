import { Check, ChevronsUpDown } from "lucide-react";
import { useEffect, useRef, useState, type KeyboardEvent } from "react";
import { cx } from "./bits";

export interface Option {
  value: string;
  label: string;
  note?: string;
}

/** A pick list (ARIA select-only combobox): arrows, Home, End, type-ahead, Escape. */
export function Select({
  id,
  label,
  options,
  value,
  onChange,
}: {
  id: string;
  label: string;
  options: Option[];
  value: string;
  onChange: (value: string) => void;
}) {
  const [open, setOpen] = useState(false);
  const [active, setActive] = useState(0);
  const typed = useRef({ text: "", at: 0 });
  const list = useRef<HTMLUListElement>(null);
  const chosen = Math.max(
    0,
    options.findIndex((option) => option.value === value),
  );
  useEffect(() => {
    if (open)
      list.current
        ?.querySelector(".is-active")
        ?.scrollIntoView?.({ block: "nearest" });
  }, [open, active]);

  function show(index = chosen) {
    setActive(index);
    setOpen(true);
  }
  function choose(index: number) {
    setOpen(false);
    const next = options[index]?.value;
    if (next !== undefined && next !== value) onChange(next);
  }
  function move(index: number) {
    setActive(Math.min(Math.max(index, 0), options.length - 1));
  }
  function onKeyDown(event: KeyboardEvent) {
    const { key } = event;
    const step = { ArrowDown: 1, ArrowUp: -1 }[key];
    if (step) {
      event.preventDefault();
      if (open) move(active + step);
      else show();
    } else if (open && (key === "Home" || key === "End")) {
      event.preventDefault();
      move(key === "Home" ? 0 : options.length - 1);
    } else if (key === "Enter" || key === " ") {
      event.preventDefault();
      if (open) choose(active);
      else show();
    } else if (key === "Escape" && open) {
      event.preventDefault();
      setOpen(false);
    } else if (
      key.length === 1 &&
      !event.ctrlKey &&
      !event.metaKey &&
      !event.altKey
    ) {
      const now = event.timeStamp;
      const text =
        (now - typed.current.at < 700 ? typed.current.text : "") +
        key.toLowerCase();
      typed.current = { text, at: now };
      const from = open ? active : chosen;
      // A new letter looks further down; a longer word may still match this one.
      const offset = text.length === 1 ? 1 : 0;
      const hit = options
        .map((_, i) => (from + offset + i) % options.length)
        // Mount paths start with "/", which nobody types.
        .find((i) =>
          options[i]!.label.toLowerCase().replace(/^\/+/, "").startsWith(text),
        );
      if (hit !== undefined) show(hit);
    }
  }

  return (
    <div className="select">
      <button
        type="button"
        id={id}
        role="combobox"
        aria-label={label}
        aria-haspopup="listbox"
        aria-expanded={open}
        aria-controls={id + "-list"}
        aria-activedescendant={open ? `${id}-${active}` : undefined}
        onClick={() => (open ? setOpen(false) : show())}
        onBlur={() => setOpen(false)}
        onKeyDown={onKeyDown}
      >
        <span>{options[chosen]?.label}</span>
        {options[chosen]?.note && <small>{options[chosen].note}</small>}
        <ChevronsUpDown aria-hidden="true" />
      </button>
      <ul
        ref={list}
        id={id + "-list"}
        role="listbox"
        aria-label={label}
        hidden={!open}
      >
        {options.map((option, index) => (
          <li
            key={option.value}
            id={`${id}-${index}`}
            role="option"
            aria-selected={option.value === value}
            className={cx(index === active && "is-active")}
            // Keep focus on the button while an option is pressed.
            onMouseDown={(event) => event.preventDefault()}
            onMouseMove={() => index !== active && setActive(index)}
            onClick={() => choose(index)}
          >
            <Check aria-hidden="true" />
            <span>{option.label}</span>
            {option.note && <small>{option.note}</small>}
          </li>
        ))}
      </ul>
    </div>
  );
}
