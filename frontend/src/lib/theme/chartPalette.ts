import type { ThemeMode } from "./types";

export interface ChartSeriesStyle { color: string; dash: "solid" | "dash" | "dot"; marker: "circle" | "square" | "triangle" | "diamond"; }

/** Theme-aware chart colors plus shape/line encodings for high contrast users. */
export const CHART_SERIES: Record<ThemeMode, ChartSeriesStyle[]> = {
  dark: [
    { color: "#56b4e9", dash: "solid", marker: "circle" },
    { color: "#e69f00", dash: "dash", marker: "square" },
    { color: "#009e73", dash: "dot", marker: "triangle" },
    { color: "#cc79a7", dash: "solid", marker: "diamond" },
  ],
  light: [
    { color: "#0072b2", dash: "solid", marker: "circle" },
    { color: "#b35c00", dash: "dash", marker: "square" },
    { color: "#007f5f", dash: "dot", marker: "triangle" },
    { color: "#8f3f71", dash: "solid", marker: "diamond" },
  ],
};

export function chartSeriesStyle(mode: ThemeMode, index: number): ChartSeriesStyle {
  const palette = CHART_SERIES[mode];
  return palette[index % palette.length];
}
