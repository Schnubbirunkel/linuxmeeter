import { describe, expect, it } from "vitest";
// @ts-ignore: only the tests use Node, so its types are not installed
import { readFileSync } from "node:fs";
import { channelHue, litSegments, THEMES, themeOf } from "./themes";

const css: string = readFileSync("src/styles/themes.css", "utf8");

describe("themes", () => {
  /// A theme from a newer version, or a hand-edited app.toml.
  it("falls back to the standard theme for unknown ids", () => {
    expect(themeOf("polar").id).toBe("standard");
    expect(themeOf(null).id).toBe("standard");
    expect(themeOf("console").id).toBe("console");
  });

  /// Panels, menus and banners only use tokens: one a theme forgets shows the
  /// standard theme's amber or dark grey in the middle of it.
  it("sets every colour that panels and banners need", () => {
    const tokens = "bg-0 bg-1 bg-2 bg-3 bg-4 border-0 border-1 text-1 text-2 text-3 accent accent-hi accent-lo accent-glow on-accent";
    for (const { id } of THEMES.slice(1)) {
      const block = css.split(`:root[data-theme="${id}"] {`)[1]!.split("}")[0]!;
      for (const t of tokens.split(" ")) expect(block, `${id} --${t}`).toContain(`--${t}:`);
    }
  });

  it("gives the colour-only themes the extra colour tokens", () => {
    const tokens = "line scrim on-state hl-top mute solo clip meter-green meter-amber meter-red meter-peak";
    for (const id of ["catppuccin-mocha", "tokyo-night"]) {
      const block = css.split(`:root[data-theme="${id}"] {`)[1]!.split("}")[0]!;
      for (const t of tokens.split(" ")) expect(block, `${id} --${t}`).toContain(`--${t}:`);
    }
  });

  it("lights no segment in silence and all of them at full scale", () => {
    expect(litSegments(-90, 40)).toBe(0);
    expect(litSegments(-60, 40)).toBe(0);
    expect(litSegments(-30, 40)).toBe(20);
    expect(litSegments(3, 40)).toBe(40);
  });

  it("spreads the channel colours over any number of channels", () => {
    expect(channelHue(0, 1)).toBe(185);
    expect(channelHue(0, 9)).toBe(185);
    expect(channelHue(8, 9)).toBe(385);
  });
});
