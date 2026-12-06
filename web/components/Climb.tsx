import { climb } from "@/lib/release";

// one real climb, drawn as the route it took: the best score after each attempt, and what
// became of the attempt. the figures are the run's own record.
const X0 = 84;
const STEP = 104;
const BASE = 236;
const RISE = 46;
const x = (attempt: number) => X0 + attempt * STEP;
const y = (score: number) => BASE - score * RISE;

const WORDS = { kept: "Kept", rejected: "Rejected", "no change": "No change" } as const;

export function Climb() {
  // the best score so far, at the start and after every attempt
  let best = climb.start.score;
  const line = [[x(0), y(best)]];
  for (const attempt of climb.attempts) {
    if (attempt.verdict === "kept" && attempt.score !== undefined) best = attempt.score;
    line.push([x(attempt.n), y(best)]);
  }
  const route = line.map(([px, py]) => `${px},${py}`).join(" ");
  const end = x(climb.attempts.length);
  const levels = Array.from({ length: climb.top + 1 }, (_, score) => score);

  return (
    <figure className="climb-chart">
      <div className="scroll" tabIndex={0}>
        <svg viewBox="0 0 760 300" role="img" aria-label={`A climb of six attempts: the score went from ${climb.start.score} to ${best} of ${climb.top} on the first attempt, and no later attempt beat it`}>
          <text className="axis-title" x="56" y="20">
            Cases passed, of {climb.top}
          </text>
          {levels.map((score) => (
            <g key={score}>
              <line className={score === 0 ? "base" : "grid"} x1="56" x2="728" y1={y(score)} y2={y(score)} />
              <text className="tick" x="44" y={y(score) + 4} textAnchor="end">
                {score}
              </text>
            </g>
          ))}
          <polygon className="ground" points={`${route} ${end},${BASE} ${x(0)},${BASE}`} />
          <polyline className="best" points={route} />

          <g>
            <title>Start: {climb.start.score} of {climb.top}</title>
            <circle className="mark-start" cx={x(0)} cy={y(climb.start.score)} r="6" />
          </g>
          {/* the check on cases the agent never sees, beside the score it was taken with */}
          <g>
            <title>Held-out check at the start: {climb.start.holdout} of {climb.top}</title>
            <path className="mark-held" transform={`translate(${x(0) + 19} ${y(climb.start.holdout)})`} d="M0 -6L6 0L0 6L-6 0Z" />
          </g>

          {climb.attempts.map((attempt) => {
            const at = x(attempt.n);
            const height = y(attempt.score ?? best);
            const said = attempt.verdict === "rejected" ? `rejected, ${attempt.score} is not better than ${best}` : attempt.verdict === "kept" ? `kept, ${attempt.score} of ${climb.top}` : "no change made";
            return (
              <g key={attempt.n}>
                <title>
                  Attempt {attempt.n}: {said}
                </title>
                {/* a ring of the ground's colour, so the mark reads on the line */}
                <circle className="clear" cx={at} cy={height} r="10" />
                {attempt.verdict === "kept" && <circle className="mark-kept" cx={at} cy={height} r="7" />}
                {attempt.verdict === "rejected" && <path className="mark-rejected" d={`M${at - 5} ${height - 5}L${at + 5} ${height + 5}M${at + 5} ${height - 5}L${at - 5} ${height + 5}`} />}
                {attempt.verdict === "no change" && <circle className="mark-none" cx={at} cy={height} r="4.5" />}
                {attempt.holdout !== undefined && (
                  <g>
                    <title>
                      Held-out check for attempt {attempt.n}: {attempt.holdout} of {climb.top}
                    </title>
                    <path className="mark-held" transform={`translate(${at + 19} ${y(attempt.holdout)})`} d="M0 -6L6 0L0 6L-6 0Z" />
                  </g>
                )}
                <text className="tick" x={at} y={BASE + 24} textAnchor="middle">
                  Attempt {attempt.n}
                </text>
                <text className={attempt.verdict === "kept" ? "verdict kept" : "verdict"} x={at} y={BASE + 43} textAnchor="middle">
                  {WORDS[attempt.verdict]}
                </text>
              </g>
            );
          })}
          <text className="tick" x={x(0)} y={BASE + 24} textAnchor="middle">
            Start
          </text>
        </svg>
      </div>
      <ul className="legend">
        <li>
          <svg viewBox="0 0 26 12" width="26" height="12" aria-hidden="true">
            <path className="best" d="M0 6H26" />
            <circle className="mark-kept" cx="13" cy="6" r="4.5" />
          </svg>
          Best score so far
        </li>
        <li>
          <svg viewBox="0 0 14 14" width="14" height="14" aria-hidden="true">
            <path className="mark-held" transform="translate(7 7)" d="M0 -6L6 0L0 6L-6 0Z" />
          </svg>
          Held-out check, on cases the agent never sees
        </li>
      </ul>
    </figure>
  );
}
