import React, { useId } from 'react';

const width = 160;
const height = 24;
const inset = 3;

/** One point per observation. Close each run separately so a timeout leaves
 * a gap in both the stroke and the fill, even between isolated readings. */
export const Sparkline = React.memo(function Sparkline({ values }: { values: (number | null)[] }) {
  const gradient = useId();
  const valid = values.filter((n): n is number => n != null && Number.isFinite(n));
  const high = Math.max(0, ...valid);
  const low = Math.min(high, ...valid);
  const span = Math.max(10, high - low, high * 0.2);
  const step = (width - 2 * inset) / Math.max(1, values.length - 1);
  const runs: { x: number; y: number }[][] = [];
  let gap = true;
  values.forEach((v, index) => {
    if (v == null || !Number.isFinite(v)) {
      gap = true;
      return;
    }
    if (gap) runs.push([]);
    gap = false;
    const x = values.length === 1 ? width - inset : inset + index * step;
    const y = height / 2 - ((v - (high + low) / 2) / span) * (height - 2 * inset);
    runs[runs.length - 1].push({ x, y });
  });

  return <svg aria-hidden="true" viewBox={`0 0 ${width} ${height}`} preserveAspectRatio="none" className="sparkline">
    <defs>
      <linearGradient id={gradient} x2="0" y2={height} gradientUnits="userSpaceOnUse">
        <stop stopColor="currentColor" stopOpacity=".28"/>
        <stop offset="1" stopColor="currentColor" stopOpacity="0"/>
      </linearGradient>
    </defs>
    <path d={`M0 ${height / 2}H${width}`} stroke="currentColor" strokeDasharray="2 4" opacity=".24"/>
    {runs.map((run, i) => {
      const end = run[run.length - 1];
      const line = 'M' + run.map(p => `${p.x.toFixed(1)},${p.y.toFixed(1)}`).join('L');
      const latest = i === runs.length - 1 && values[values.length - 1] != null;
      return <g key={i}>
        {run.length > 1 && <>
          <path d={`${line}V${height}H${run[0].x}Z`} fill={`url(#${gradient})`}/>
          <path d={line} className="sparkline-path" vectorEffect="non-scaling-stroke"/>
        </>}
        {(latest || run.length === 1) && <circle cx={end.x} cy={end.y} r={latest ? 2.4 : 1.6} fill="currentColor"/>}
      </g>;
    })}
  </svg>;
});
