// Draws the sponsor tier icons from the SalTyDB mark: a halite hopper
// crystal on the dark tile of the app icon. Each tier is a stage of the
// crystal's growth. Run: node docs/assets/sponsors/generate.mjs
import { writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
const C30 = Math.cos(Math.PI / 6);
const f = (n) => n.toFixed(2);
const poly = (pts, fill, extra = '') =>
  `<polygon points="${pts.map(([x, y]) => `${f(x)},${f(y)}`).join(' ')}" fill="${fill}"${extra}/>`;

// A cube of edge s whose front-bottom-centre of the top face is (cx, cy),
// with `terraces` stepped floors (the last coral when `leaf`).
function crystal(cx, cy, s, terraces, leaf) {
  const hw = s * C30;
  const out = [];
  out.push(poly([[cx + hw, cy + s / 2], [cx, cy + s], [cx, cy], [cx + hw, cy - s / 2]], '#93AECA'));
  out.push(poly([[cx - hw, cy + s / 2], [cx, cy + s], [cx, cy], [cx - hw, cy - s / 2]], '#C9D9E8'));
  out.push(poly([[cx, cy - s], [cx + hw, cy - s / 2], [cx, cy], [cx - hw, cy - s / 2]], '#FFFFFF'));
  const floors = ['#EDF4FA', '#DCE8F2', '#D0DFEC'];
  const step = s / 5, wall = s / 10;
  for (let i = 1; i <= terraces; i++) {
    const fy = cy - s + step * i;          // top vertex of floor i
    const w = hw * (1 - 0.2 * i);
    const sy = (fy + cy) / 2;              // side vertices of floor i
    out.push(poly([[cx, fy], [cx - w, sy], [cx - w, sy - wall], [cx, fy - wall]], '#93AECA'));
    out.push(poly([[cx, fy], [cx + w, sy], [cx + w, sy - wall], [cx, fy - wall]], '#C9D9E8'));
    const last = i === terraces;
    out.push(poly([[cx, fy], [cx + w, sy], [cx, cy], [cx - w, sy]], last && leaf ? '#FF6B4A' : floors[i - 1]));
  }
  return out.join('');
}

function sparkle(x, y, r, opacity) {
  const k = r * 0.22;
  return `<path d="M${x},${y - r} Q${x + k},${y - k} ${x + r},${y} Q${x + k},${y + k} ${x},${y + r} Q${x - k},${y + k} ${x - r},${y} Q${x - k},${y - k} ${x},${y - r} Z" fill="#2DD4BF" opacity="${opacity}"/>`;
}

function tile(body, glow = 0.3) {
  return `<svg xmlns="http://www.w3.org/2000/svg" width="512" height="512" viewBox="0 0 1024 1024">`
    + `<defs><linearGradient id="bg" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#123456"/><stop offset="1" stop-color="#06121F"/></linearGradient>`
    + `<radialGradient id="glow" cx="0.5" cy="0.48" r="0.5"><stop offset="0" stop-color="#2DD4BF" stop-opacity="${glow}"/><stop offset="1" stop-color="#2DD4BF" stop-opacity="0"/></radialGradient></defs>`
    + `<rect width="1024" height="1024" rx="228" fill="url(#bg)"/><circle cx="512" cy="500" r="470" fill="url(#glow)"/>`
    + body + `</svg>\n`;
}

const tiers = {
  // A grain of salt: a small, plain cube.
  'tier-grain': tile(crystal(512, 560, 210, 0, false) + sparkle(760, 300, 36, 0.8), 0.18),
  // A crystal starting to hollow: two terraces, no leaf yet.
  'tier-crystal': tile(crystal(512, 560, 270, 2, false) + sparkle(790, 260, 40, 1) + sparkle(235, 360, 20, 0.6), 0.26),
  // The full hopper crystal of the mark, down to the coral leaf cell.
  'tier-hopper': tile(crystal(512, 545, 300, 3, true) + sparkle(805, 255, 40, 1) + sparkle(215, 330, 18, 0.7) + sparkle(820, 760, 22, 0.6), 0.34),
  // Fund a feature: one leaf cell, the cell a query reads, lifted out.
  'tier-feature': tile(crystal(512, 560, 230, 1, true)
    + `<circle cx="512" cy="${f(560 - 230 * 0.6)}" r="150" fill="none" stroke="#FF6B4A" stroke-opacity="0.35" stroke-width="10" stroke-dasharray="4 26" stroke-linecap="round"/>`
    + sparkle(770, 290, 34, 0.9), 0.22),
};

for (const [name, svg] of Object.entries(tiers)) writeFileSync(join(here, `${name}.svg`), svg);
console.log(Object.keys(tiers).join(' '));
