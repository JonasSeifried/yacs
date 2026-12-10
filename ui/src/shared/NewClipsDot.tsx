/**
 * The dot on a space with new clips: seen as a dot, read out as words (a
 * label on a plain span isn't read by every screen reader).
 */
export function NewClipsDot({ label = "new clips" }: { label?: string }) {
  return (
    <>
      <span className="space-dot" aria-hidden="true" />
      <span className="visually-hidden">, {label}</span>
    </>
  );
}
