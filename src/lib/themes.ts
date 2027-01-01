/** The looks to choose from. Colours, fonts and shapes are in
 *  `styles/themes.css` (`:root[data-theme="…"]`); this file has what is drawn
 *  on canvases.
 *
 *  Segmented meters are painted once per size, lit and unlit, and each frame
 *  only copies the lit part up to the level: two image copies per channel
 *  instead of a hundred rectangles.
 */
export type ThemeId = "standard" | "silver" | "phosphor" | "rgb" | "console" | "catppuccin-mocha" | "tokyo-night";

/** One segment of a meter column. `db` is the level it stands for. */
export interface Segment {
  x: number;
  y: number;
  w: number;
  h: number;
  db: number;
  lit: boolean;
  hue: number;
  /** The theme's accent colour. */
  accent: string;
}

export interface SegmentMeter {
  /** Whole width and that of one channel's column, px. */
  width: number;
  column: number;
  /** Segment height including the gap, px. */
  pitch: number;
  paint: (ctx: CanvasRenderingContext2D, s: Segment) => void;
}

export interface Theme {
  id: ThemeId;
  name: string;
  hint: string;
  /** Background, panel, text and accents for the preview in the settings. */
  preview: { bg: string; panel: string; bars: string[] };
  /** Extra display at the top of every strip. */
  display?: "vu" | "spectrum";
  meter?: SegmentMeter;
  textKnobs?: boolean;
  /** Coloured light behind the strips. */
  glow?: boolean;
  /** Level history in the top bar. */
  trace?: boolean;
}

const rect = (ctx: CanvasRenderingContext2D, s: Segment, gap: number, color: string) => {
  ctx.fillStyle = color;
  ctx.fillRect(s.x, s.y + gap / 2, s.w, s.h - gap);
};

export const THEMES: Theme[] = [
  {
    id: "standard",
    name: "Standard",
    hint: "Dark and plain, amber accents.",
    preview: { bg: "#121317", panel: "#1e2026", bars: ["#2bd96a", "#2bd96a", "#f5b800"] },
  },
  {
    id: "silver",
    name: "Silver 82 (dark)",
    hint: "Hi-fi rack in dark brushed metal, with a spectrum per channel.",
    preview: { bg: "#2b2e31", panel: "#080c0d", bars: ["#7df7e6", "#7df7e6", "#ff6a3a"] },
    display: "spectrum",
    meter: {
      width: 12,
      column: 5,
      pitch: 6,
      paint: (ctx, s) =>
        rect(ctx, s, 1.8, s.db > -8 ? (s.lit ? "#ff6a3a" : "#2b1712") : s.lit ? "#7df7e6" : "#11231f"),
    },
  },
  {
    id: "phosphor",
    name: "Phosphor terminal",
    hint: "Green tube monitor with a level trace in the title bar.",
    preview: { bg: "#050806", panel: "#0b1a10", bars: ["#5dff8f", "#5dff8f", "#5dff8f"] },
    textKnobs: true,
    trace: true,
    meter: {
      width: 19,
      column: 8.6,
      pitch: 8,
      paint: (ctx, s) => {
        ctx.fillStyle = s.accent;
        if (!s.lit) {
          ctx.globalAlpha = 0.25;
          ctx.fillRect(s.x + s.w / 2 - 0.75, s.y + s.h / 2 - 0.75, 1.5, 1.5);
        } else if (s.db > -8) {
          ctx.fillRect(s.x, s.y + 0.5, s.w, s.h - 1);
        } else {
          ctx.globalAlpha = 0.85;
          for (let i = 0; i < 3; i++) ctx.fillRect(s.x + i * 3, s.y + 1, 2.3, s.h - 2);
        }
        ctx.globalAlpha = 1;
      },
    },
  },
  {
    id: "rgb",
    name: "RGB night",
    hint: "Every channel in its own colour, with light behind it that follows the level.",
    preview: { bg: "#050508", panel: "#0c0c13", bars: ["#3df0ff", "#8d7bff", "#ff5fc4"] },
    glow: true,
    meter: {
      width: 21,
      column: 9,
      pitch: 5,
      paint: (ctx, s) =>
        rect(ctx, s, 2, !s.lit ? "#191923" : s.db > -5 ? "#ff3b4f" : `hsl(${s.hue + ((s.db + 60) / 60) * 55} 100% 60%)`),
    },
  },
  {
    id: "console",
    name: "Console 78",
    hint: "Studio desk with wooden cheeks, lit buttons and swinging VU needles.",
    preview: { bg: "#5a3520", panel: "#52626d", bars: ["#67e05a", "#ffc13a", "#b23c31"] },
    display: "vu",
    meter: {
      width: 14,
      column: 7,
      pitch: 8,
      paint: (ctx, s) => {
        const c = s.db > -6 ? ["#ff4a36", "#43201c"] : s.db > -18 ? ["#ffc13a", "#40341a"] : ["#67e05a", "#1d3820"];
        const dot = (r: number) => {
          ctx.beginPath();
          ctx.arc(s.x + s.w / 2, s.y + s.h / 2, r, 0, 7);
          ctx.fill();
        };
        ctx.fillStyle = c[s.lit ? 0 : 1]!;
        if (s.lit) {
          ctx.globalAlpha = 0.3;
          dot(3.5);
          ctx.globalAlpha = 1;
        }
        dot(2.4);
      },
    },
  },
  {
    id: "catppuccin-mocha",
    name: "Catppuccin Mocha",
    hint: "Muted pastels on a deep dark base.",
    preview: { bg: "#181825", panel: "#313244", bars: ["#a6e3a1", "#a6e3a1", "#f9e2af"] },
  },
  {
    id: "tokyo-night",
    name: "Tokyo Night",
    hint: "Midnight blue with neon accents.",
    preview: { bg: "#16161e", panel: "#292e42", bars: ["#9ece6a", "#9ece6a", "#e0af68"] },
  },
];

export function themeOf(id: string | null | undefined): Theme {
  return THEMES.find((t) => t.id === id) ?? THEMES[0]!;
}

/** Channel colours run from cyan over violet to orange, however many there are. */
export function channelHue(index: number, count: number): number {
  return Math.round(185 + (count > 1 ? index / (count - 1) : 0) * 200);
}

/** Lit segments of `n` for a level on the -60…0 dBFS scale. */
export function litSegments(db: number, n: number): number {
  return Math.max(0, Math.min(n, Math.ceil(((db + 60) / 60) * n)));
}
