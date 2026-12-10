import { useDialog } from "../shared/useDialog";
import { type Stored, activeSpace, channelOf } from "../platform/stored";
import { NewClipsDot } from "../shared/NewClipsDot";

/**
 * The spaces this device is in, from the name at the top: a dot on those with
 * new clips, the shown one checked, and joining or starting another.
 */
export function SpacePicker(props: {
  stored: Stored;
  /** Channel ids of spaces with new clips. */
  dots: string[];
  /** A send is under way, into the space shown: no switching until it's done. */
  busy: boolean;
  onPick: (channel: string) => void;
  onAdd: () => void;
  onClose: () => void;
}) {
  const { stored, dots, busy, onPick, onAdd, onClose } = props;
  const shown = activeSpace(stored);
  const sheet = useDialog(onClose);
  return (
    <div className="sheet-backdrop" onClick={onClose}>
      <div
        ref={sheet}
        tabIndex={-1}
        className="sheet"
        role="dialog"
        aria-modal="true"
        aria-labelledby="picker-title"
        onClick={(e) => e.stopPropagation()}>
        <div className="sheet-head">
          <h2 id="picker-title">Spaces</h2>
          <button className="link" onClick={onClose}>
            Close
          </button>
        </div>
        {busy && (
          <p className="muted small" id="picker-busy">
            Sending to {shown?.name}. Switch spaces once it's sent.
          </p>
        )}
        <ul className="space-list">
          {stored.spaces.map((space) => {
            const channel = channelOf(space.secret);
            const current = space === shown;
            return (
              <li key={channel}>
                <button
                  className={current ? "space-choice current" : "space-choice"}
                  aria-current={current}
                  disabled={busy && !current}
                  aria-describedby={busy && !current ? "picker-busy" : undefined}
                  onClick={() => (current ? onClose() : onPick(channel))}
                >
                  <span className="space-choice-name">{space.name}</span>
                  {!current && dots.includes(channel) && <NewClipsDot />}
                  {current && <span aria-hidden="true">✓</span>}
                </button>
              </li>
            );
          })}
        </ul>
        <button className="ghost" onClick={onAdd} disabled={busy} aria-describedby={busy ? "picker-busy" : undefined}>
          Join or start a space
        </button>
      </div>
    </div>
  );
}
