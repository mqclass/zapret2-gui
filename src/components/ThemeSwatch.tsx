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
      className={`relative block overflow-hidden ${className}`}
      style={{
        background: `linear-gradient(180deg, ${def.preview.bg} 0%, ${def.preview.sky} 100%)`,
      }}
    >
      <span
        className="absolute left-1/2 rounded-full"
        style={{
          height: "90%",
          aspectRatio: "1",
          bottom: risen ? "-2%" : "-20%",
          transform: "translateX(-50%)",
          background: `radial-gradient(circle at 50% 40%, ${c1} 0%, ${c2} 55%, ${c3} 100%)`,
          boxShadow: `0 0 18px ${c2}aa`,
          transition: "bottom 0.6s cubic-bezier(0.22,1,0.36,1)",
        }}
      />
      <span
        className="absolute inset-x-0 bottom-0 h-[22%]"
        style={{ background: def.preview.bg }}
      />
      <span className="absolute inset-x-0 bottom-[22%] h-px bg-white/20" />
      <span className="absolute inset-0 rounded-[inherit] ring-1 ring-inset ring-white/[0.06]" />
    </span>
  );
};
