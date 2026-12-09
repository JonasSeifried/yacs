import { useEffect, useState } from "react";
import { type Stored, loadStored, session } from "../platform/stored";
import { type InviteLink, forgetInviteLink, parseInviteLink } from "./link";
import { JoinFromLink } from "./JoinFromLink";
import { Welcome } from "./Welcome";
import { Home } from "./Home";

// Read once at startup, then removed from the address bar.
const initialLink = parseInviteLink(location.hash);
if (initialLink) forgetInviteLink();

export function App() {
  const [stored, setStored] = useState<Stored | null>(loadStored);
  const [link, setLink] = useState<InviteLink | null>(initialLink);
  /** A space was just started here: add the other devices first. */
  const [started, setStarted] = useState(false);
  const current = session(stored);

  // An invite link opened while the app is already open only changes the hash.
  useEffect(() => {
    const onHash = () => {
      const next = parseInviteLink(location.hash);
      if (!next) return;
      forgetInviteLink();
      setLink(next);
    };
    window.addEventListener("hashchange", onHash);
    return () => window.removeEventListener("hashchange", onHash);
  }, []);

  // The spaces' keys live in this site's storage, which Safari clears after
  // 7 days unused in a tab and Chrome may evict when the disk runs low. Best
  // effort: the browser decides.
  const secret = current?.secret;
  useEffect(() => {
    if (secret) navigator.storage?.persist?.().catch(() => {});
  }, [secret]);

  if (link) {
    return (
      <JoinFromLink
        link={link}
        stored={stored}
        onDone={(next) => {
          setLink(null);
          if (next) setStored(next);
        }}
      />
    );
  }
  if (!stored || !current) {
    return (
      <Welcome
        stored={stored}
        onStarted={(next) => {
          setStarted(true);
          setStored(next);
        }}
        onLink={setLink}
      />
    );
  }
  return <Home key={current.secret} stored={stored} current={current} addFirst={started} onChange={setStored} />;
}
