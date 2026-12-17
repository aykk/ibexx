import { benchmarks } from "@/lib/release";

// one plain card for each thing measured: a short title, a bar for each row, the figure at the
// bar's end, one small line under it. the highlighted rows wear the brand's colour.
type Row = { name: string; value: number; show?: string; ours?: boolean };
export type Chart = { id: string; point: string; title: string; unit: string; top?: number; rows: Row[]; how?: string };

const format = (value: number) => (value >= 10000 && value % 1000 === 0 ? `${value / 1000}k` : value.toLocaleString("en-US"));

export function Charts({ charts }: { charts: Chart[] }) {
  return (
    <div className="charts" style={{ ["--n" as string]: charts.length }}>
      {charts.map((chart) => {
        // drawn against the chart's own top when it has one (a count out of 40), else against the largest
        const top = chart.top ?? Math.max(...chart.rows.map((row) => row.value));
        return (
          <figure key={chart.id} className="chart">
            <figcaption>
              <span className="point">{chart.point}</span>
              <span className="title">
                {chart.title}
              </span>
            </figcaption>
            <ul>
              {chart.rows.map((row) => (
                <li key={row.name} className={(row.ours ?? row.name === "Ibexx") ? "ours" : undefined} title={`${row.name}: ${row.show ?? row.value.toLocaleString("en-US")} ${chart.unit}`}>
                  <span className="who">{row.name}</span>
                  <span className="track">
                    <span className="bar" style={{ ["--share" as string]: row.value / top }} />
                    <span className="value">{row.show ?? format(row.value)}</span>
                  </span>
                </li>
              ))}
            </ul>
            {chart.how && <p className="how">{chart.how}</p>}
          </figure>
        );
      })}
    </div>
  );
}

export function Benchmarks() {
  return <Charts charts={benchmarks} />;
}
