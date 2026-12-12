// the route: up from the foot of the page's first screen on the left, behind the mark, and on
// up the same way until it runs out under the bar at the top. the box is as wide as the window
// and the mark's middle is a third of the way down it, so the line is drawn in shares of the box
// and its stroke keeps its own width.

// it keeps to the left of the name, passes the mark, and never turns back down
const LINE = "M0 98 C5 95.33 8 88 13 84 S20 77.33 22.5 68 S26 53.33 30 47.33 S39 39.33 46 37 S53.5 33.5 56 32 S63 27 66 19 S71 5 73 0";
// the stops on the way
const CAMPS = [
  [13, 84],
  [22.5, 68],
  [30, 47.33],
];

export function Route() {
  return (
    <div className="route-box" aria-hidden="true">
      <svg viewBox="0 0 100 100" preserveAspectRatio="none">
        {/* it is there from the start: the owner did not want it drawn on as the page opens */}
        <path className="route" d={LINE} fill="none" vectorEffect="non-scaling-stroke" />
      </svg>
      {CAMPS.map(([left, top], n) => (
        <i key={n} className="camp" style={{ left: `${left}%`, top: `${top}%` }} />
      ))}
    </div>
  );
}
