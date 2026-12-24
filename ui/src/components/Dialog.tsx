import { X } from "lucide-react";
import {
  createContext,
  useContext,
  useEffect,
  useId,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from "react";
import { act } from "../lib/api";
import { refresh } from "../lib/query";

/** The browser's own modal: it traps focus, closes on Escape and gives focus back. */
export function Dialog({
  title,
  sheet = false,
  onClose,
  children,
}: {
  title: ReactNode;
  sheet?: boolean;
  onClose: () => void;
  children: ReactNode;
}) {
  const dialog = useRef<HTMLDialogElement>(null);
  const id = useId();
  useEffect(() => {
    const node = dialog.current!;
    const opener = document.activeElement as HTMLElement | null;
    node.showModal();
    return () => {
      node.close();
      if (opener?.isConnected) opener.focus({ preventScroll: true });
    };
  }, []);
  return (
    <dialog
      ref={dialog}
      className={sheet ? "sheet" : "confirm"}
      aria-labelledby={id}
      onCancel={(event) => {
        event.preventDefault();
        onClose();
      }}
      onClick={(event) => {
        if (event.target === event.currentTarget) onClose();
      }}
    >
      <div className="dialog-body">
        <header>
          <h2 id={id}>{title}</h2>
          {sheet && (
            <button
              type="button"
              className="icon-button"
              aria-label="Close"
              onClick={onClose}
            >
              <X />
            </button>
          )}
        </header>
        {children}
      </div>
    </dialog>
  );
}

export interface Action {
  method: "POST" | "DELETE";
  path: string;
  title: string;
  warning: string;
  /** The word on the button that does it. */
  verb: string;
}
interface Actions {
  /** Ask first, then do it. Resolves to whether it was done. */
  confirm: (action: Action) => Promise<boolean>;
  error: string;
  dismiss: () => void;
}
const ActionContext = createContext<Actions | null>(null);
export const useActions = () => useContext(ActionContext)!;

export function ActionProvider({ children }: { children: ReactNode }) {
  const [asked, setAsked] = useState<{
    action: Action;
    done: (ok: boolean) => void;
  }>();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const actions = useMemo(
    () => ({
      confirm: (action: Action) =>
        new Promise<boolean>((done) => setAsked({ action, done })),
      error,
      dismiss: () => setError(""),
    }),
    [error],
  );
  function finish(ok: boolean) {
    asked?.done(ok);
    setAsked(undefined);
  }
  async function go({ method, path, title }: Action) {
    setBusy(true);
    setError("");
    try {
      await act(method, path);
      finish(true);
    } catch (reason) {
      setError(`${title.replace(/\?$/, "")}: ${(reason as Error).message}`);
      finish(false);
    }
    setBusy(false);
    refresh();
  }
  return (
    <ActionContext value={actions}>
      {children}
      {asked && (
        <Dialog
          title={asked.action.title}
          onClose={() => !busy && finish(false)}
        >
          <p>{asked.action.warning}</p>
          <footer>
            <button
              type="button"
              className="button"
              autoFocus
              disabled={busy}
              onClick={() => finish(false)}
            >
              Cancel
            </button>
            <button
              type="button"
              className="button is-danger"
              disabled={busy}
              onClick={() => void go(asked.action)}
            >
              {asked.action.verb}
            </button>
          </footer>
        </Dialog>
      )}
    </ActionContext>
  );
}
