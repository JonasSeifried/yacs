import { type FormEvent, useRef, useState } from "react";
import { type TakenInvite, enterSpace, joinWithCode, takeInvite } from "../platform/web";
import { DEFAULT_SPACE_NAME, type Stored } from "../platform/stored";
import { type InviteLink, guessDeviceName } from "./link";
import { DeviceNameField, IosHomeScreenHint, Screen } from "./parts";
import { errorText } from "./hooks";

/**
 * The "Join?" step: nothing is fetched or stored until the tap, so a link
 * preview in a messenger can't use up the invite.
 */
export function JoinFromLink(props: { link: InviteLink; stored: Stored | null; onDone: (s: Stored | null) => void }) {
  const { link } = props;
  const [deviceName, setDeviceName] = useState(() => props.stored?.deviceName ?? guessDeviceName());
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  /**
   * The relay hands an invite out once, so a retry after a failed join can't
   * take it again. Kept with its link: another one can open on this screen.
   */
  const taken = useRef<{ link: InviteLink; invite: TakenInvite } | null>(null);
  const replacing = (props.stored?.spaces.length ?? 0) > 0;

  const submit = async (e: FormEvent) => {
    e.preventDefault();
    setBusy(true);
    setError(null);
    try {
      if (link.kind === "invite" || link.kind === "code") {
        let invite = taken.current?.link === link ? taken.current.invite : null;
        if (!invite) {
          invite = link.kind === "invite" ? await takeInvite(link.secret) : await joinWithCode(link.code, deviceName);
          taken.current = { link, invite };
        }
        props.onDone(await enterSpace(invite.space, invite.name, invite.token, deviceName));
      } else {
        props.onDone(await enterSpace(link.secret, link.name ?? DEFAULT_SPACE_NAME, link.token, deviceName));
      }
    } catch (e) {
      setError(errorText(e));
      setBusy(false);
    }
  };

  return (
    <Screen>
      <form className="card pair" onSubmit={submit}>
        <h1>{link.kind === "space" && link.name ? `Join “${link.name}”?` : "Join a space?"}</h1>
        <p className="muted">
          This device will share clips with the devices in it through <b>{location.host}</b>, end-to-end encrypted.
          {replacing && " This replaces the space this device is in now."}
        </p>
        <IosHomeScreenHint />
        <DeviceNameField value={deviceName} onChange={setDeviceName} />
        {error && <p className="error">{error}</p>}
        <button className="primary" disabled={busy}>
          {busy ? (link.kind === "code" ? "Waiting for the other device…" : "Joining…") : "Join"}
        </button>
        <button type="button" className="ghost" onClick={() => props.onDone(null)} disabled={busy}>
          Cancel
        </button>
      </form>
    </Screen>
  );
}
