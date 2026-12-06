import type { CSSProperties } from "react";

// a summit drawn as contour rings: the ground the mark stands on. the rings are worked out
// here, the same every time, so nothing is fetched or generated.

const LEVELS = 20;
// where the top is, as a share of the picture. the mark is laid over this point.
const PEAK = { x: (500 + (LEVELS - 1) * 4.2) / 1000, y: (500 - (LEVELS - 1) * 6.5) / 1000 };

function ring(radius: number, level: number): string {
  const points: [number, number][] = [];
  // each ring leans a little off the one below it, as a real slope does
  const cx = 500 + level * 4.2;
  const cy = 500 - level * 6.5;
  for (let step = 0; step < 120; step++) {
    const a = (step / 120) * Math.PI * 2;
    const wobble =
      1 +
      0.085 * Math.sin(3 * a + 0.6 + level * 0.21) +
      0.05 * Math.sin(5 * a + 2.1 - level * 0.13) +
      0.03 * Math.sin(8 * a + 4.0 + level * 0.3);
    // a ridge running down to the lower left, where the route comes up
    const ridge = 1 + 0.2 * Math.exp(-Math.pow((a - 2.45) / 0.42, 2));
    const r = radius * wobble * ridge;
    points.push([cx + Math.cos(a) * r, cy + Math.sin(a) * r * 0.86]);
  }
  return points.map(([x, y], n) => `${n ? "L" : "M"}${x.toFixed(1)} ${y.toFixed(1)}`).join("") + "Z";
}

export function Summit() {
  const rings = Array.from({ length: LEVELS }, (_, level) => ({ level, d: ring(470 - level * 20.5, level) }));
  return (
    <svg className="summit" viewBox="0 0 1000 1000" aria-hidden="true" style={{ "--px": PEAK.x, "--py": PEAK.y } as CSSProperties}>
      <g stroke="#a9a4c8" strokeLinejoin="round">
        {rings.map(({ level, d }) => (
          // each level a shade lighter than the one below, so the ground rises in steps.
          // every fifth line heavier, as on a map.
          <path key={level} d={d} fill="#a9a4c8" fillOpacity={0.018} strokeWidth={level % 5 === 0 ? 1.7 : 1} strokeOpacity={level % 5 === 0 ? 0.36 : 0.18} />
        ))}
      </g>
    </svg>
  );
}
