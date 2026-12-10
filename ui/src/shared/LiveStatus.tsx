/**
 * Where notices ("Copied", "Sent", errors) are read out: always on the page
 * and not shown, since screen readers miss a live region that appears with
 * its text already in it. The notice people see is shown as before.
 */
export function LiveStatus({ text }: { text: string | null | undefined }) {
  return (
    <div className="visually-hidden" role="status" aria-live="polite" aria-atomic="true">
      {text ?? ""}
    </div>
  );
}
