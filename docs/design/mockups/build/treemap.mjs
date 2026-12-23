// Squarified treemap (Bruls, Huizing, van Wijk). The app uses the same layout: children sorted by size, largest first.
export function squarify(items, x, y, w, h) {
  const out = []; const total = items.reduce((a, i) => a + i.size, 0); if (!total) return out;
  const k = (w * h) / total; let rest = [...items].sort((a, b) => b.size - a.size);
  const worst = (row, side) => { const s = row.reduce((a, i) => a + i.size * k, 0); return Math.max(...row.map((i) => { const r = (i.size * k); return Math.max((side * side * r) / (s * s), (s * s) / (side * side * r)); })); };
  while (rest.length) {
    const side = Math.min(w, h); let line = [rest[0]]; let n = 1;
    while (n < rest.length && worst([...line, rest[n]], side) <= worst(line, side)) line.push(rest[n++]);
    rest = rest.slice(n); const s = line.reduce((a, i) => a + i.size * k, 0); const t = s / side; let o = 0;
    for (const i of line) { const l = (i.size * k) / t; out.push(w >= h ? { ...i, x, y: y + o, w: t, h: l } : { ...i, x: x + o, y, w: l, h: t }); o += l; }
    if (w >= h) { x += t; w -= t; } else { y += t; h -= t; }
  }
  return out;
}
