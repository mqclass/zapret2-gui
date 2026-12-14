import React from "react";
import { ThemeDef } from "../utils/theme";

/** Tiny landscape preview of a theme: its night sky, horizon and sun. */
export const ThemeSwatch: React.FC<{ def: ThemeDef; className?: string; risen?: boolean }> = ({
  def,
  className = "",
  risen = true,
}) => {
  const [c1, c2, c3] = def.preview.sun;
  return (
    <span
      aria-hidden="true"
      className={`relative isolate block overflow-hidden ${className}`}
      style={{
        background: `radial-gradient(ellipse 85% 105% at 55% 84%, ${c2}88, ${def.preview.sky} 51%, ${def.preview.bg})`,
      }}
    >
      <svg viewBox="0 0 120 64" preserveAspectRatio="none" className="absolute inset-0 h-full w-full" fill={c1}>
        <path d="M14 17h1v1h-1zM27 28h1v1h-1zM92 11h1v1h-1zM101 24h1.5v1.5H101zM37 9h1v1h-1z"/>
        <path d="M28 49a37 37 0 0 1 74 0M34 49a31 31 0 0 1 62 0" fill="none" stroke={c2} opacity=".36"/>
      </svg>
      <span
        className="absolute left-[54%] rounded-full"
        style={{
          height: "66%",
          aspectRatio: "1",
          bottom: "4%",
          transform: `translate(-50%, ${risen ? '0' : '26%'})`,
          background: `linear-gradient(${c1}, ${c2} 52%, ${c3})`,
          boxShadow: `0 0 14px ${c2}88`,
          transition: "transform .28s var(--ease-out)",
        }}
      />
      <svg viewBox="0 0 120 64" preserveAspectRatio="none" className="absolute inset-0 h-full w-full">
        <path d="M0 31 12 36 22 34 40 41 45 40 59 49H0ZM73 49l20-12 6 2 21-10v20Z" fill={def.preview.sky}/>
        <path d="M0 38l17 4 9-2 24 9h31l16-7 8 1 15-6v27H0Z" fill={def.preview.bg}/>
        <path d="M0 49h120M46 52h24m3 0h8m-26 4h15m-11 4h7" stroke={c2} opacity=".7"/>
      </svg>
      <span className="absolute inset-0 rounded-[inherit] ring-1 ring-inset ring-white/[0.06]" />
    </span>
  );
};
