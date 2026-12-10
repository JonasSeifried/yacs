import { useCallback, useEffect, useState } from "react";
import { type Stored, loadStored, reloadStored, session, watchStored } from "../platform/stored";
import { type AppLink, forgetLink, parseLink } from "./link";
import { JoinFromLink } from "./JoinFromLink";
import { DropView } from "./DropView";
import { Welcome } from "./Welcome";
import { Home } from "./Home";
import { type Draft, EMPTY_DRAFT } from "./Composer";

// Read once at startup, then removed from the address bar. A share link
// comes first: it's opened without a space, before anything else. It stays
// in the address bar while it's shown, so a reload shows it again (with
// what was opened, kept for the tab: see `DropView`).
const initialLink = parseLink(location.hash);
if (initialLink && initialLink.kind !== "drop") forgetLink();

export function App() {
  const [stored, setStored] = useState<Stored | null>(loadStored);
  const [link, setLink] = useState<AppLink | null>(initialLink);
  /** A space was just started here: add the other devices first. */
  const [started, setStarted] = useState(false);
  /** Joining or starting another space, from the picker. */
  const [adding, setAdding] = useState(false);
  /** What's typed or picked to send, kept across spaces. */
  const [draft, setDraft] = useState<Draft>(EMPTY_DRAFT);
  const onDraft = useCallback((change: (d: Draft) => Draft) => setDraft(change), []);
  const current = session(stored);

  // A link opened while the app is already open only changes the hash.
  useEffect(() => {
    const onHash = () => {
      const next = parseLink(location.hash);
      if (!next) return;
      if (next.kind !== "drop") forgetLink();
      setLink(next);
    };
    window.addEventListener("hashchange", onHash);
    return () => window.removeEventListener("hashchange", onHash);
  }, []);

  // Another window or tab joined, left or renamed a space (the installed app
  // and the browser share storage): this one shows what's stored now, so its
  // next change doesn't write the other's away. The space shown stays, unless
  // it was left there.
  useEffect(() => watchStored(() => setStored((view) => reloadStored(view))), []);

  // The spaces' keys live in this site's storage, which Safari clears after
  // 7 days unused in a tab and Chrome may evict when the disk runs low. Best
  // effort: the browser decides.
  const secret = current?.secret;
  useEffect(() => {
    if (secret) navigator.storage?.persist?.().catch(() => {});
  }, [secret]);

  if (link?.kind === "drop") {
    const close = () => {
      forgetLink();
      setLink(null);
    };
    return <DropView key={link.secret} link={link} hasSpaces={current !== null} onClose={close} />;
  }
  if (link) {
    return (
      <JoinFromLink
        link={link}
        stored={stored}
        onDone={(next) => {
          setLink(null);
          if (next) {
            setAdding(false);
            setStored(next);
          }
        }}
      />
    );
  }
  if (!stored || !current || adding) {
    return (
      <Welcome
        stored={stored}
        onStarted={(next) => {
          setAdding(false);
          setStarted(true);
          setStored(next);
        }}
        onLink={setLink}
        onCancel={current ? () => setAdding(false) : undefined}
      />
    );
  }
  return (
    <Home
      // Another space: its own screen, and what waited for Undo is sent.
      key={current.secret}
      stored={stored}
      current={current}
      addFirst={started}
      draft={draft}
      onDraft={onDraft}
      onChange={(next, invite = false) => {
        setStarted(invite);
        setStored(next);
      }}
      onAddSpace={() => setAdding(true)}
    />
  );
}
