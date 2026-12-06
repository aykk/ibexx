// the route up to the mark: from the foot of the page's first screen to the top, with the
// places it stopped on the way. the box ends at the mark's middle, whatever the window's width,
// so the line is drawn in shares of the box and its stroke keeps its own width.

// it keeps to the left of the name, and turns in to the mark above it
const LINE = "M0 97 C10 93 16 82 26 76 S40 66 45 52 S52 30 60 21 S78 9 92 5.5";
const CAMPS = [
  [26, 76],
  [45, 52],
  [60, 21],
];

export function Route() {
  return (
    <div className="route-box" aria-hidden="true">
      <svg viewBox="0 0 100 100" preserveAspectRatio="none">
        <defs>
          {/* drawn on from the foot to the top, once, as the page opens */}
          <mask id="route-drawn" maskUnits="userSpaceOnUse" x="0" y="0" width="100" height="100">
            <path className="route-reveal" d={LINE} pathLength={1} fill="none" stroke="#fff" strokeWidth="7" />
          </mask>
        </defs>
        <path className="route" d={LINE} fill="none" mask="url(#route-drawn)" vectorEffect="non-scaling-stroke" />
      </svg>
      {CAMPS.map(([left, top], n) => (
        <i key={n} className="camp" style={{ left: `${left}%`, top: `${top}%`, animationDelay: `${0.7 + n * 0.55}s` }} />
      ))}
    </div>
  );
}
