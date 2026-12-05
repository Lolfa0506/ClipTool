// The theme of the last start, before the first picture is drawn. (app.js then takes it from the settings.)
try {
  const theme = localStorage.getItem("theme");
  if (theme) document.documentElement.dataset.theme = theme;
} catch {}

/** Own design on top of the theme: accent color ("" = the theme's), background picture (URL, "" = none),
 *  how much the picture is faded into the theme color (percent) and blurred (px). Also used by app.js. */
let designShown = {};
function applyDesign(d) {
  const was = designShown, root = document.documentElement, s = root.style;
  designShown = { ...d };
  if (d.accent !== was.accent) {
    if (d.accent) {
      const n = parseInt(d.accent.slice(1), 16);
      const lin = (c) => { c /= 255; return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4; };
      const lum = 0.2126 * lin(n >> 16) + 0.7152 * lin((n >> 8) & 255) + 0.0722 * lin(n & 255);
      s.setProperty("--accent", d.accent);
      s.setProperty("--accent-2", `color-mix(in srgb, ${d.accent} 84%, #000)`);
      s.setProperty("--accent-hover", `color-mix(in srgb, ${d.accent} 82%, #fff)`);
      s.setProperty("--on-accent", lum > 0.42 ? "#111216" : "#ffffff");
    } else {
      for (const p of ["--accent", "--accent-2", "--accent-hover", "--on-accent"]) s.removeProperty(p);
    }
  }
  // (A picture is only set anew when it is another one: that is what costs time.)
  if (d.bg !== was.bg) {
    root.classList.toggle("has-bg", !!d.bg);
    if (d.bg) s.setProperty("--bg-image", `url("${d.bg}")`); else s.removeProperty("--bg-image");
  }
  if (d.dim !== was.dim) s.setProperty("--bg-dim", String(Math.min(95, Math.max(0, +d.dim || 0)) / 100));
  if (d.blur !== was.blur) s.setProperty("--bg-blur", `${Math.min(40, Math.max(0, +d.blur || 0))}px`);
}
try {
  const d = JSON.parse(localStorage.getItem("design") || "null");
  if (d && typeof d === "object") applyDesign(d);
} catch {}
