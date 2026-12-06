import { benchmarks } from "@/lib/release";

// one small chart for each thing measured: three tools, one bar each, the figure at its end.
// Ibexx wears the brand's colour in every chart and the other two stay grey.
const format = (value: number) => (value >= 10000 && value % 1000 === 0 ? `${value / 1000}k` : value.toLocaleString("en-US"));

export function Benchmarks() {
  return (
    <div className="charts">
      {benchmarks.map((chart) => {
        // a count out of 40 is drawn against 40. a token count is drawn against the largest.
        const top = chart.unit === "of 40" ? 40 : Math.max(...chart.rows.map((row) => row.value));
        return (
          <figure key={chart.id} className="chart">
            <figcaption>
              <span className="title">{chart.title}</span>
              <span className="better">{chart.lower ? "Lower is better" : "Higher is better"}</span>
            </figcaption>
            <ul>
              {chart.rows.map((row) => (
                <li key={row.name} className={row.name === "Ibexx" ? "ours" : undefined} title={`${row.name}: ${row.value.toLocaleString("en-US")} ${chart.unit}`}>
                  <span className="who">{row.name}</span>
                  <span className="track">
                    <span className="bar" style={{ width: `${(row.value / top) * 100}%` }} />
                  </span>
                  <span className="value">{format(row.value)}</span>
                </li>
              ))}
            </ul>
            <p className="how">{chart.how}</p>
          </figure>
        );
      })}
    </div>
  );
}
