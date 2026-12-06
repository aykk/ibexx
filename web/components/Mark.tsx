// the mark: a front-facing ibex head. the same paths the app draws.
export function Mark({ size = 20 }: { size?: number }) {
  return (
    <svg className="mark" viewBox="0 0 24 24" width={size} height={size} role="img" aria-label="Ibexx">
      <path d="M9 11.6C8.4 7.6 6.4 4.6 3 2.8C8 3.8 11.2 7 11.6 11.6Z" />
      <path d="M15 11.6C15.6 7.6 17.6 4.6 21 2.8C16 3.8 12.8 7 12.4 11.6Z" />
      <path d="M9 11.5H15L13.6 18.2L12 21.5L10.4 18.2Z" />
      <path d="M8.7 12.5L5.4 12.3L7.9 14.7Z" />
      <path d="M15.3 12.5L18.6 12.3L16.1 14.7Z" />
    </svg>
  );
}
