import * as s from './shell.mjs';
import { icon, file } from './icons.mjs';
import { squarify } from './treemap.mjs';
export const screens = {};
// For a page that is not one window of 1440 x 900.
export const sizes = {};
const add = (name, title, inner, css) => { screens[name] = s.page(`Bex: ${title}`, inner, css); };

const downloadsCrumb = `<span style="padding:0 4px 0 6px">${file('downloads')}</span>` + s.crumbs(['This PC', 'Local Disk (C:)', 'Users', 'sam', 'Downloads']);
const downloadsNav = s.navrow({ crumb: downloadsCrumb, search: 'Search Downloads' });
const listBox = (inner, { thumb = [32, 520], cols = s.COLS, names = s.COLNAMES, sort = 1, dir } = {}) => `<main class="list" style="--cols:${cols}">${s.columns(names, sort, dir)}<div class="rows">${inner}</div>${thumb ? `<i class="scroll" style="top:${thumb[0]}px;height:${thumb[1]}px"></i>` : ''}</main>`;
const freeC = '<span>71.4 GB free of 476 GB</span>';
const status1 = s.statusbar(['26 items', '1 item selected, 3.61 MB'], freeC);
const downloads = (o = {}) => s.windowOf({
  top: o.top ?? s.titlebar(s.TABS), nav: o.nav ?? downloadsNav, cmds: o.cmds ?? s.folderCommands({ archive: o.archive, preview: o.preview ?? false }),
  body: s.navpane() + `<div class="content">${listBox(s.listOf(s.D, o.cls ?? {}))}${o.aside ?? ''}</div>`, status: o.status ?? status1,
});
const pdfSel = { 'Rack layout B2 rev 7.pdf': 'sel first last' };

// 1. Main window
add('main-window', 'Downloads with the preview pane', downloads({ cls: pdfSel, aside: s.previewPane, preview: true }));

// 2. Vertical tabs
const vtabs = (small) => {
  const t = [...s.TABS, ['folder', 'site-backup-logs'], ['home', 'Home']];
  return `<div class="vtabs ${small ? 'small' : ''}">
  <div class="vhead"><span class="ib">${icon('paneLeft')}</span>${small ? '' : '<span class="grow"></span>'}<span class="ib">${icon('add', 14)}</span></div>
  ${t.map(([k, n, c = '']) => `<div class="vt ${c}"><span>${s.tabGlyph(k)}</span>${small ? '' : `<span class="grow cut-off">${n}</span><span class="close">${icon('close', 12)}</span>`}</div>`).join('\n  ')}
</div>`;
};
const vcss = `
.vwindow { display: flex; height: 100%; }
.vtabs { width: var(--bex-tabstrip-width); padding: 0 4px; flex: none; }
.vtabs.small { width: var(--bex-tabstrip-width-collapsed); }
.vhead { height: var(--bex-navrow-height); display: flex; align-items: center; padding: 0 4px; }
.small .vhead { height: auto; flex-direction: column; padding: 6px 4px 4px; gap: 4px; }
.vt { height: 32px; display: flex; align-items: center; gap: 8px; padding: 0 4px 0 10px; border-radius: 4px; color: var(--text-fill-color-secondary); margin-bottom: 2px; }
.small .vt { padding: 0; justify-content: center; }
.vt.on { background: var(--layer-on-mica-base-alt-fill-color-default); color: var(--text-fill-color-primary); }
.vt .close { width: 24px; height: 24px; display: grid; place-items: center; visibility: hidden; }
.vt.on .close { visibility: visible; }
.vmain { flex: 1; min-width: 0; display: flex; flex-direction: column; background: var(--layer-on-mica-base-alt-fill-color-default); border-radius: 8px 0 0 0; }
.vtop { display: flex; } .vtop .navrow { flex: 1; min-width: 0; } .vtop .captions { height: var(--bex-navrow-height); } .vtop .captions span { height: 40px; }`;
const vertical = (small) => `<div class="vwindow">${vtabs(small)}
<div class="vmain"><div class="vtop">${downloadsNav}${s.captions}</div>
${s.folderCommands({ preview: true })}
<div class="body">${s.navpane()}<div class="content">${listBox(s.listOf(s.D, pdfSel), { cols: small ? s.COLS : 'minmax(0,1fr) 148px 128px 80px' })}${s.previewPane}</div></div>
${status1}</div></div>`;
add('vertical-tabs', 'Vertical tabs', vertical(false), vcss);
add('vertical-tabs-collapsed', 'Vertical tabs, collapsed', vertical(true), vcss);

// 3. Quick Look
const bars = [['Site A', 71, 84], ['Site B', 52, 63], ['Site C', 40, 41], ['Lab', 18, 26]];
const slide = `<div class="slide"><h1>Backup storage grew 18% this quarter</h1><p>Used capacity by site, in TB. Site B reaches its limit in March at this rate.</p>
<svg viewBox="0 0 700 260" width="100%" font-family="Segoe UI, system-ui" font-size="15" fill="#323130">${bars.map(([n, a, b], i) => `<text x="0" y="${34 + i * 60}">${n}</text><rect x="90" y="${14 + i * 60}" width="${a * 6.4}" height="14" fill="#a9bdd1"/><rect x="90" y="${31 + i * 60}" width="${b * 6.4}" height="14" fill="#1f5f99"/><text x="${98 + b * 6.4}" y="${43 + i * 60}" font-size="14">${b}</text>`).join('')}</svg>
<div class="key"><i style="background:#a9bdd1"></i>Q3<i style="background:#1f5f99"></i>Q4</div></div>`;
const thumbs = ['Q4 capacity review', 'Summary', 'Compute', 'Backup storage', 'Network', 'Requests'];
add('quick-look', 'Quick Look over the list', downloads({
  cls: { 'vendor-firmware-2.4.1.zip': 'sel first', 'Q4 capacity review.pptx': 'sel focus', 'Rack layout B2 rev 7.pdf': 'sel last' },
  status: s.statusbar(['26 items', '3 items selected, 1.86 GB'], freeC),
}) + `<div class="ql"><header>${file('pptx')}<b class="cut-off">Q4 capacity review.pptx</b><span class="sec num">Item 2 of 3</span><span class="grow"></span>
<span class="ib">${icon('back')}</span><span class="ib">${icon('forward')}</span><span class="divider-v"></span><span class="btn" style="font-size:12px;height:28px">Open with PowerPoint</span><span class="ib">${icon('fullScreen')}</span><span class="ib">${icon('close', 12)}</span></header>
<div class="qlbody"><div class="film">${thumbs.map((t, i) => `<div class="th ${i === 3 ? 'on' : ''}"><span class="num">${i + 1}</span><div><b>${t}</b>${i ? '<i></i><i style="width:60%"></i>' : ''}</div></div>`).join('')}</div><div class="qlstage">${slide}</div></div>
<footer class="num"><span>Slide 4 of 12</span><span class="grow"></span><span>14.2 MB</span><span>12/23/2026 9:18 AM</span></footer></div>`, `
.ql { position: absolute; left: 268px; top: 116px; width: 1000px; height: 640px; display: flex; flex-direction: column; background: var(--solid-background-fill-color-quarternary); border: 1px solid var(--surface-stroke-color-default); border-radius: 8px; box-shadow: var(--bex-elevation-dialog); overflow: hidden; }
.ql header { height: 44px; display: flex; align-items: center; gap: 8px; padding: 0 6px 0 14px; flex: none; }
.ql header b { font-weight: 600; font-size: 14px; line-height: 20px; }
.ql footer { height: 28px; display: flex; align-items: center; gap: 16px; padding: 0 14px; color: var(--text-fill-color-secondary); flex: none; }
.qlbody { flex: 1; min-height: 0; display: flex; background: var(--solid-background-fill-color-base); }
.film { width: 164px; padding: 12px 8px 0 4px; flex: none; overflow: hidden; }
.th { display: flex; gap: 6px; padding: 5px 6px 5px 0; border-radius: 4px; } .th > span { width: 18px; text-align: right; color: var(--text-fill-color-secondary); }
.th > div { width: 120px; height: 67px; background: #fff; border: 1px solid rgba(0,0,0,.14); padding: 9px 8px; color: #323130; font-size: 8px; line-height: 10px; }
.th b { font-weight: 600; display: block; margin-bottom: 6px; } .th i { display: block; height: 4px; background: #d5dde5; margin-bottom: 4px; }
.th.on > div { outline: 2px solid var(--accent-fill-color-default); outline-offset: 1px; } .th.on > span { color: var(--text-fill-color-primary); }
.qlstage { flex: 1; display: grid; place-items: center; padding: 16px 20px 16px 8px; }
.slide { width: 100%; aspect-ratio: 16/9; background: #fff; color: #201f1e; padding: 38px 46px; box-shadow: 0 0 0 1px rgba(0,0,0,.1), var(--bex-elevation-tooltip); font-family: var(--font-text); }
.slide h1 { font: 600 26px/32px var(--font-display); } .slide p { font-size: 14px; line-height: 20px; color: #605e5c; margin: 6px 0 20px; }
.key { display: flex; align-items: center; gap: 8px; font-size: 13px; margin-top: 4px; } .key i { width: 12px; height: 12px; } .key i + i { margin-left: 16px; }`);

// 4. Storage
const G = (name, cat, size) => ({ name, cat, size });
const tree = [
  { name: 'Users\\sam', kids: [G('win-build-template.vhdx', 'archives', 21.3), G('Recordings', 'media', 19.8), G('Datacenter walkthrough.mp4', 'media', 14.3), G('site-backup-logs', 'code', 8.42), G('AppData\\Local\\Packages', 'other', 13.6), G('AppData\\Local\\Temp', 'other', 9.7), G('source\\repos', 'code', 17.8), G('Outlook archive.pst', 'documents', 15.2), G('Project documents', 'documents', 14.2), G('Site survey photos', 'pictures', 12.4), G('rack-photos', 'pictures', 3.9), G('Installers', 'apps', 7.1), G('AppData\\Roaming', 'other', 5.3), G('ubuntu-24.04.3.iso', 'archives', 2.71), G('vendor-firmware.zip', 'archives', 1.84)] },
  { name: 'VMs', kids: [G('win-build.vhdx', 'archives', 48.2), G('sql-test.vhdx', 'archives', 25.8)] },
  { name: 'Program Files', kids: [G('Microsoft Visual Studio', 'apps', 17.9), G('SQL Server', 'apps', 9.4), G('Docker', 'apps', 6.8), G('Adobe', 'apps', 4.6), G('Microsoft Office', 'apps', 4.1), G('88 smaller items', 'apps', 3.5)] },
  { name: 'Windows', kids: [G('WinSxS', 'other', 12.6), G('System32', 'other', 9.8), G('Installer', 'apps', 5.9), G('SoftwareDistribution', 'other', 3.4), G('31 smaller items', 'other', 2.2)] },
  { name: 'ProgramData', kids: [G('SQL backups', 'code', 13.1), G('Package Cache', 'apps', 8.2), G('Logs', 'code', 4.4), G('19 smaller items', 'other', 1.8)] },
  { name: 'Program Files (x86)', kids: [G('Windows Kits', 'apps', 12.7), G('CAD viewer', 'apps', 4.9), G('24 smaller items', 'apps', 4.1)] },
  { name: 'pagefile.sys', cat: 'other', size: 19.0 }, { name: 'hiberfil.sys', cat: 'other', size: 12.8 },
];
for (const f of tree) if (f.kids) f.size = f.kids.reduce((a, k) => a + k.size, 0);
const gb = (n) => (n >= 100 ? n.toFixed(0) : n >= 10 ? n.toFixed(1) : n.toFixed(2)) + ' GB';
const TW = 852, TH = 646;
let hot = null;
const tile = (t, ox = 0, oy = 0) => {
  const x = Math.round(t.x + ox), y = Math.round(t.y + oy), w = Math.round(t.x + ox + t.w) - x - 1, h = Math.round(t.y + oy + t.h) - y - 1;
  const on = t.name === 'win-build.vhdx'; if (on) hot = { x, y, w, h };
  const lab = w > 58 && h > 20, two = lab && h > 38;
  return `<div class="tile ${on ? 'hot' : ''}" style="left:${x}px;top:${y}px;width:${w}px;height:${h}px;background:var(--bex-category-${t.cat});color:var(--bex-category-${t.cat}-ink)">${lab ? `<span class="cut-off">${t.name.split('\\').pop()}</span>` : ''}${two ? `<span class="num">${gb(t.size)}</span>` : ''}</div>`;
};
const treemap = squarify(tree, 0, 0, TW, TH).map((f) => {
  if (!f.kids) return tile(f);
  const x = Math.round(f.x), y = Math.round(f.y), w = Math.round(f.x + f.w) - x, h = Math.round(f.y + f.h) - y;
  return `<div class="fold" style="left:${x}px;top:${y}px;width:${w - 1}px;height:22px"><b class="cut-off">${f.name}</b><span class="num">${gb(f.size)}</span></div>` + squarify(f.kids, 0, 0, w, h - 24).map((k) => tile(k, x, y + 22)).join('');
}).join('\n');
const leaves = tree.flatMap((f) => (f.kids ? f.kids.map((k) => ({ ...k, at: `C:\\${f.name}` })) : [{ ...f, at: 'C:\\' }]));
const cats = [['archives', 'Archives and disk images'], ['apps', 'Apps'], ['other', 'System and other'], ['code', 'Code and data'], ['media', 'Video and audio'], ['documents', 'Documents'], ['pictures', 'Pictures']].map(([k, n]) => [k, n, leaves.filter((l) => l.cat === k).reduce((a, l) => a + l.size, 0)]).sort((a, b) => b[2] - a[2]);
const used = cats.reduce((a, c) => a + c[2], 0);
const ranked = leaves.filter((l) => !/smaller items/.test(l.name)).sort((a, b) => b.size - a.size).slice(0, 15);
const rank = ranked.map((l) => `<div class="rk ${l.name === 'win-build.vhdx' ? 'hot' : ''}"><i style="background:var(--bex-category-${l.cat})"></i><div class="grow"><div class="cut-off">${l.name.split('\\').pop()}</div><div class="cut-off sec">${l.at}${l.name.includes('\\') ? '\\' + l.name.split('\\').slice(0, -1).join('\\') : ''}</div></div><span class="num">${gb(l.size)}</span></div>`).join('\n');
const storageCmds = `<div class="cmdbar">${s.cb('refresh', 'Rescan')}${s.cb('stop', 'Stop', { off: true })}${s.bar}${s.cb('folderOpen', 'Open file location', { off: true })}${s.cb('delete', '', { off: true })}${s.bar}${s.cb('filter', 'All files', { chev: true })}${s.cb('more')}</div>`;
add('storage', 'Storage tab', s.windowOf({
  top: s.titlebar(s.tabsOn(4)), cmds: storageCmds,
  nav: s.navrow({ crumb: `<span style="padding:0 4px 0 6px">${icon('storage')}</span>` + s.crumbs(['Storage', 'Local Disk (C:)']), search: 'Search Local Disk (C:)' }),
  body: s.navpane('Local Disk (C:)') + `<div class="content"><div class="sto"><div class="sum"><h1>405 GB used, 71.4 GB free</h1><span class="sec num">Scanned 1,284,906 files in 6.2 seconds at 9:51 AM. 2.2 GB in 3 folders couldn’t be read.</span></div>
<div class="seg">${cats.map((c) => `<i style="flex:${c[2]};background:var(--bex-category-${c[0]})"></i>`).join('')}<i style="flex:71.4;background:var(--control-alt-fill-color-quarternary)"></i></div>
<div class="leg">${cats.map((c) => `<span><i style="background:var(--bex-category-${c[0]})"></i>${c[1]}<span class="num sec">${gb(c[2])}</span></span>`).join('')}</div>
<div class="split"><div class="map" style="width:${TW}px;height:${TH}px">${treemap}<div class="tip" style="left:${hot.x + 96}px;top:${hot.y + 92}px"><b style="font-weight:600">win-build.vhdx</b><br><span class="sec">C:\\VMs</span><br><span class="num">48.2 GB, 11.9% of used space</span><br><span class="num sec">Modified 12/22/2026 7:14 PM</span></div></div>
<div class="rank"><div class="rh">Largest items</div>${rank}</div></div></div></div>`,
  status: s.statusbar([`${gb(used)} in 1,284,906 files`], freeC, false),
}), `
.sto { flex: 1; min-width: 0; padding: 12px 0 0 16px; display: flex; flex-direction: column; }
.sum { display: flex; align-items: baseline; gap: 16px; padding-right: 16px; } .sum h1 { font: 600 20px/28px var(--font-display); }
.seg { display: flex; gap: 2px; height: var(--bex-meter-height-large); margin: 8px 16px 8px 0; } .seg i:first-child { border-radius: 4px 0 0 4px; } .seg i:last-child { border-radius: 0 4px 4px 0; }
.leg { display: flex; gap: 18px; padding-bottom: 12px; white-space: nowrap; } .leg > span { display: flex; align-items: center; gap: 6px; } .leg i { width: 10px; height: 10px; border-radius: 2px; } 
.split { display: flex; gap: 12px; } .map { position: relative; flex: none; }
.tile { position: absolute; padding: 3px 6px; overflow: hidden; border-radius: 2px; display: flex; flex-direction: column; }
.tile.hot { outline: 2px solid var(--focus-stroke-color-outer); outline-offset: -2px; box-shadow: inset 0 0 0 3px var(--focus-stroke-color-inner); }
.fold { position: absolute; display: flex; gap: 8px; align-items: center; padding: 0 4px 0 2px; } .fold b { font-weight: 600; } .fold .num { color: var(--text-fill-color-secondary); white-space: nowrap; }
.rank { flex: 1; min-width: 0; padding-right: 8px; } .rh { height: 22px; font-weight: 600; padding-left: 8px; display: flex; align-items: center; }
.rk { height: 42px; display: flex; align-items: center; gap: 8px; padding: 0 8px; border-radius: 4px; } .rk > i { width: 4px; height: 28px; border-radius: 2px; } .rk.hot { background: var(--subtle-fill-color-secondary); }`);

// 5. S3
const S3 = [['prefix', 'configs', '', 'Folder', '', ''], ['prefix', 'restore-tests', '', 'Folder', '', '']].concat(
  Array.from({ length: 26 }, (_, i) => { const d = new Date(Date.UTC(2026, 11, 22 - i)); const mm = d.getUTCMonth() + 1, dd = d.getUTCDate(); return ['zip', `files01-2026-${mm}-${String(dd).padStart(2, '0')}.tar.zst`, `${mm}/${dd}/2026 2:${String(14 + (i * 7) % 40).padStart(2, '0')} AM`, 'ZST File', `${(41.2 - i * 0.23 + (i % 3) * 0.31).toFixed(1)} GB`, i < 14 ? 'Standard' : 'Glacier Instant']; }));
const s3row = (r, c = '') => `<div class="row ${c}"><div class="name">${file(r[0])}<span class="cut-off">${r[1]}</span></div><div>${r[2]}</div><div>${r[3]}</div><div>${r[5]}</div><div class="r">${r[4]}</div></div>`;
const s3cols = { cols: 'minmax(0,1fr) 160px 120px 148px 96px', names: [['Name'], ['Last modified'], ['Type'], ['Storage class'], ['Size', 'r']], dir: 'chevronDown' };
const s3cmds = (sel) => `<div class="cmdbar">${s.cb('upload', 'Upload', { chev: true })}${s.cb('newFolder', 'New folder')}${s.bar}${s.cb('download', 'Download', { off: !sel })}${s.cb('copy', '', { off: !sel })}${s.cb('paste')}${s.cb('rename', '', { off: !sel })}${s.cb('link', '', { off: !sel })}${s.cb('delete', '', { off: !sel })}${s.bar}${s.cb('sort', 'Sort', { chev: true })}${s.cb('view', 'View', { chev: true })}${s.cb('more')}<span class="grow"></span>${s.cb('paneRight', 'Preview')}</div>`;
const s3window = s.windowOf({
  top: s.titlebar(s.tabsOn(2)), cmds: s3cmds(true),
  nav: s.navrow({ crumb: `<span style="padding:0 4px 0 6px">${file('bucket')}</span>` + s.crumbs(['S3', 'backups-prod', 'nightly']), search: 'Filter by prefix' }),
  body: s.navpane('backups-prod') + `<div class="content">${listBox(S3.map((r, i) => s3row(r, i === 4 ? 'sel first' : i === 5 ? 'sel last' : '')).join('') + '<div class="loading"><i></i></div>', { ...s3cols, thumb: [32, 84] })}</div>`,
  status: s.statusbar(['1,000 objects, loading more…', '2 items selected, 81.9 GB'], '<span>s3.dc1.example.internal</span>'),
});
const s3css = `.loading { position: absolute; left: 0; right: 0; top: 27px; height: 2px; overflow: hidden; } .loading i { display: block; width: 34%; height: 100%; margin-left: 22%; border-radius: 1px; background: var(--accent-fill-color-default); }`;
add('s3', 'S3 tab', s3window, s3css);
const fld = (l, v, { f = '', hint = '', combo = false } = {}) => `<label>${l}</label><div>${combo ? `<div class="combo"><span>${v}</span>${icon('chevronDown', 12)}</div>` : `<div class="input ${f}">${v}</div>`}${hint ? `<p class="sec">${hint}</p>` : ''}</div>`;
add('s3-add-location', 'Add S3 location', s3window + `<div class="smoke"></div><div class="dialog" style="left:446px;top:118px;width:548px"><div class="top"><h1>Add S3 location</h1><div class="form">
${fld('Name', 'build-artifacts<span class="caret"></span>', { f: 'focus' })}${fld('Endpoint', 'https://s3.dc1.example.internal', { hint: 'Leave empty for Amazon S3.' })}${fld('Region', 'us-east-1')}${fld('Bucket', 'build-artifacts')}${fld('Prefix', '<span class="sec">Optional, for example releases/2026/</span>')}${fld('Sign in with', 'Profile in .aws\\credentials', { combo: true })}${fld('Profile', 'dc1-readonly', { combo: true })}
<span></span><div class="ck"><span class="cbx">${icon('check', 12)}</span>Use path-style addresses</div></div>
<div class="ok">${icon('done')}<span>Connected. The bucket is readable. Uploading and deleting are not allowed for this profile.</span></div></div>
<div class="btns"><span class="btn primary">Add</span><span class="btn">Test connection</span><span class="btn">Cancel</span></div></div>`, s3css + `
.form { display: grid; grid-template-columns: 112px 1fr; gap: 12px 16px; } .form label { line-height: 32px; } .form p { font-size: 12px; line-height: 16px; margin-top: 4px; }
.ck { display: flex; align-items: center; gap: 8px; } .cbx { width: 20px; height: 20px; border-radius: 4px; background: var(--accent-fill-color-default); color: var(--text-on-accent-fill-color-primary); display: grid; place-items: center; }
.ok { display: flex; gap: 10px; align-items: flex-start; margin-top: 16px; padding: 12px; border-radius: 4px; background: var(--system-fill-color-success-background); border: 1px solid var(--card-stroke-color-default); } .ok svg { color: var(--system-fill-color-success); margin-top: 2px; }`);

// 6. Terminal
const T = (c, t) => `<span style="color:var(--${c})">${t}</span>`;
const prompt = (c) => `PS C:\\Users\\sam\\Downloads&gt; ${c}`;
const term = [
  prompt(`${T('y', 'Get-ChildItem')} ${T('d', '-File')} | ${T('y', 'Sort-Object')} Length ${T('d', '-Descending')} | ${T('y', 'Select-Object')} ${T('d', '-First')} 6 Name, Length`), '',
  T('g', 'Name                                      Length'), T('g', '----                                      ------'),
  'win-build-template.vhdx              22870491136', 'ubuntu-24.04.3-live-server-arm64.iso  2909810688', 'rack-photos.zip                       2050847215', 'vendor-firmware-2.4.1.zip             1975684956', 'All hands 2026-12-17.mp4              1460288880', 'site-backup-logs.7z                    641728512', '', '',
  prompt(`${T('y', 'Get-FileHash')} .\\vendor-firmware-2.4.1.zip ${T('d', '-Algorithm')} SHA256`), '',
  T('g', 'Algorithm       Hash'), T('g', '---------       ----'), 'SHA256          9F2C1E7B04D85A6631C0B7E2F4A98D3350E6BB17C2D94F08A1E5736CDB82F490', '',
  prompt(`${T('y', 'robocopy')} .\\site-backup-logs P:\\releases\\logs /E /MT:16 /NFL /NDL`), '',
  '   ROBOCOPY     ::     Robust File Copy for Windows', '', '   Source : C:\\Users\\sam\\Downloads\\site-backup-logs\\', '     Dest : P:\\releases\\logs\\', '',
  '               Total    Copied   Skipped  Mismatch    FAILED    Extras', '    Dirs :        38        38         0         0         0         0', '   Files :      1914      1914         0         0         0         0', '   Bytes :   8.424 g   8.424 g         0         0         0         0', '   Times :   0:03:12   0:00:14                       0:00:00   0:00:01', '',
  prompt('<span class="cur"></span>')];
add('terminal', 'Terminal tab', s.windowOf({
  top: s.titlebar(s.tabsOn(3)), nav: s.navrow({ crumb: downloadsCrumb, search: 'Find in terminal' }),
  cmds: `<div class="cmdbar">${s.cb('add', 'New terminal', { chev: true })}${s.bar}${s.cb('copy', '', { off: true })}${s.cb('paste')}${s.bar}${s.cb('folderOpen', 'Open folder')}${s.cb('clear', 'Clear')}${s.cb('more')}</div>`,
  body: s.navpane() + `<div class="content term"><pre>${term.join('\n')}</pre><i class="scroll" style="top:120px;height:600px"></i></div>`,
  status: s.statusbar(['Windows PowerShell', '128 × 41'], '', false),
}), `
.term { background: #fafafa; color: #383a42; position: relative; --y: #a8650b; --d: #4f525d; --g: #2f7d32; } [data-theme="dark"] .term { background: #0c0c0c; color: #ccc; --y: #f9f1a5; --d: #9a9a9a; --g: #16c60c; }
.term pre { font: 400 13px/18px var(--font-mono); padding: 8px 12px; } .cur { display: inline-block; width: 1px; height: 15px; background: currentColor; vertical-align: -3px; }`);

// 7. Home
const pins = [['desktop', 'Desktop', 'C:\\Users\\sam'], ['downloads', 'Downloads', 'C:\\Users\\sam'], ['documents', 'Documents', 'C:\\Users\\sam'], ['pictures', 'Pictures', 'C:\\Users\\sam'], ['folder', 'Vendor drops', '\\\\files01\\drops'], ['folder', 'Releases', 'P:\\releases'], ['bucket', 'backups-prod', 's3.dc1.example.internal'], ['bucket', 'build-artifacts', 's3.dc1.example.internal']];
const drv = [['windrive', 'Local Disk (C:)', 85, '71.4 GB free of 476 GB'], ['drive', 'Data (D:)', 38, '1.12 TB free of 1.81 TB'], ['netdrive', 'Projects (P:)', 95, '96.0 GB free of 1.95 TB']];
const recent = [...s.D.Today, ...s.D.Yesterday.slice(1), ...s.D['Earlier this week'].slice(0, 2)].map((r, i) => `<div class="row"><div class="name">${file(r[0])}<span class="cut-off">${r[1]}</span></div><div>${r[2]}</div><div>${i % 4 === 3 ? 'P:\\releases' : 'C:\\Users\\sam\\Downloads'}</div><div class="r">${r[4]}</div></div>`).join('');
add('home', 'Home', s.windowOf({
  top: s.titlebar([['home', 'Home', 'on'], ...s.TABS.slice(1)]), cmds: s.folderCommands({ sel: false, preview: false }),
  nav: s.navrow({ crumb: `<span style="padding:0 4px 0 6px">${icon('home')}</span>` + s.crumbs(['Home']), search: 'Search Home', up: false }),
  body: s.navpane('Home') + `<div class="content"><div class="home">
<h2>${icon('chevronDown', 12)}Drives</h2><div class="drv">${drv.map(([k, n, p, f], i) => `<div class="dr ${i === 1 ? 'hover' : ''}">${file(k, 40)}<div class="grow"><div>${n}</div>${s.meter(p, 'big')}<div class="sec num">${f}</div></div></div>`).join('')}</div>
<h2>${icon('chevronDown', 12)}Pinned</h2><div class="pins">${pins.map(([k, n, p]) => `<div class="pn">${file(k, 32)}<div class="grow"><div class="cut-off">${n}</div><div class="sec cut-off">${p}</div></div></div>`).join('')}</div>
<h2>${icon('chevronDown', 12)}Recent</h2><div class="rec" style="--cols:minmax(0,1fr) 170px 240px 92px">${s.columns([['Name'], ['Date modified'], ['Location'], ['Size', 'r']], 1)}${recent}</div></div></div>`,
  status: s.statusbar(['3 drives', '8 pinned', '10 recent files'], '', false),
}), `
.home { flex: 1; padding: 8px 12px; } .home h2 { font: 600 14px/20px var(--font-text); display: flex; align-items: center; gap: 8px; height: 36px; padding-left: 8px; }
.drv, .pins { display: grid; grid-template-columns: repeat(4, minmax(0, 1fr)); gap: 4px; padding-left: 8px; margin-bottom: 8px; } .drv { grid-template-columns: repeat(4, minmax(0, 1fr)); }
.dr, .pn { display: flex; align-items: center; gap: 12px; padding: 8px; border-radius: 4px; min-width: 0; } .dr.hover { background: var(--subtle-fill-color-secondary); }
.meter.big { height: var(--bex-meter-height-large); border-radius: 4px; margin: 5px 0 4px; } .rec .cols { margin-right: 0; padding-right: 4px; } .rec .row { margin-right: 4px; }`);

// 8. Menus
const mi = (ic, l, { ac = '', sub = false, hover = false, off = false, dot = false } = {}) => `<div class="mi ${hover ? 'hover' : ''} ${off ? 'off' : ''}"><span class="slot">${dot ? '<svg width="16" height="16" viewBox="0 0 16 16"><circle cx="8" cy="8" r="2" fill="currentColor"/></svg>' : ''}${ic ? icon(ic) : ''}</span><span>${l}</span>${ac ? `<span class="ac">${ac}</span>` : ''}${sub ? `<span class="sub">${icon('chevronRight', 12)}</span>` : ''}</div>`;
const sep = '<div class="msep"></div>';
const verbs = `<div class="mverbs">${[['cut', 'Cut'], ['copy', 'Copy'], ['rename', 'Rename'], ['share', 'Share'], ['delete', 'Delete']].map(([i, l]) => `<span>${icon(i)}${l}</span>`).join('')}</div>`;
export const zipMenu = verbs + sep + mi('openNew', 'Open', { ac: 'Enter' }) + mi('quickLook', 'Quick Look', { ac: 'Space' }) + mi('openWith', 'Open with', { sub: true }) + sep + mi('extract', 'Extract here', { hover: true }) + mi('', 'Extract to “vendor-firmware-2.4.1\\”') + mi('', 'Extract to…') + sep + mi('compress', 'Compress to', { sub: true }) + mi('link', 'Copy as path', { ac: 'Ctrl+Shift+C' }) + mi('info', 'Properties', { ac: 'Alt+Enter' }) + sep + mi('more', 'Show more options', { ac: 'Shift+right-click' });
const viewMenu = mi('', 'Extra large icons', { ac: 'Ctrl+Shift+1' }) + mi('', 'Large icons', { ac: 'Ctrl+Shift+2' }) + mi('', 'Medium icons', { ac: 'Ctrl+Shift+3' }) + mi('', 'List', { ac: 'Ctrl+Shift+5' }) + mi('', 'Details', { ac: 'Ctrl+Shift+6', dot: true }) + mi('', 'Tiles', { ac: 'Ctrl+Shift+7' }) + sep + mi('', 'Row height', { sub: true, hover: true }) + mi('', 'Group by', { sub: true }) + sep + mi('check', 'File name extensions') + mi('', 'Hidden items') + mi('check', 'Folder sizes') + sep + mi('', 'Preview pane', { ac: 'Alt+P' });
add('menus', 'Context menu and View menu (shown together for reference)', downloads({ cls: { 'site-backup-logs.7z': '', 'vendor-firmware-2.4.1.zip': 'sel first last' }, archive: true, cmds: s.folderCommands({ archive: true, preview: false, viewOn: true }), status: s.statusbar(['26 items', '1 item selected, 1.84 GB'], freeC) })
  + `<div class="menu" style="left:404px;top:122px;width:272px">${viewMenu}</div><div class="menu" style="left:673px;top:300px;width:180px">${mi('', 'Compact')}${mi('', 'Default', { dot: true })}${mi('', 'Comfortable')}</div>
<div class="menu" style="left:900px;top:206px;width:344px">${zipMenu}</div>`);

// 9. States
const st = { 'Q4 capacity review.pptx': 'hover', 'Rack layout B2 rev 7.pdf': 'sel first', 'Switch inventory (3).xlsx': 'sel last', 'site-backup-logs.7z': 'focus', 'node-v24.12.0-arm64.msi': 'cut', 'ubuntu-24.04.3-live-server-arm64.iso': 'sel first last focus', 'invoices-2026': 'drop', 'All hands 2026-12-17.mp4': 'sel inactive first last', 'fonts-archive.zip': 'sel first', 'robocopy-files01.log': 'sel', 'license-report.html': 'sel last' };
const stated = s.listOf(s.D, st).replace('<span class="cut-off">PuTTY-0.83-installer.exe</span>', '<span class="rename"><mark>PuTTY-0.83-installer</mark>.exe</span>');
const note = (y, t, d) => `<div class="note" style="top:${y}px"><b>${t}</b> ${d}</div>`;
add('states', 'Row states', downloads({ preview: false, status: s.statusbar(['26 items', '7 items selected, 4.19 GB'], freeC), aside: '<div class="notes"></div>' }).replace(s.listOf(s.D, {}), stated)
  + `<div class="ann">${note(221, 'Hover', 'Subtle fill. No transition.')}${note(249, 'Selected', 'Neighbours join into one shape.')}${note(365, 'Focused, not selected', 'Ctrl+arrow keys. 1 px ring, no fill.')}${note(421, 'Cut', 'Icon at 50% until paste.')}${note(509, 'Focused and selected', 'Ring and fill together.')}${note(593, 'Drop target', 'Accent ring. The tag names the action.')}${note(653, 'Rename', 'Name selected, extension not.')}${note(681, 'Selected, focus elsewhere', 'Neutral fill.')}${note(765, 'Selection rectangle', 'Rows join as it reaches them.')}</div>
<div class="marq" style="left:500px;top:738px;width:260px;height:76px"></div><div class="tip" style="left:452px;top:612px">Move to invoices-2026</div>`, `
.notes { width: 372px; border-left: 1px solid var(--divider-stroke-color-default); flex: none; } .note { position: absolute; left: 1084px; line-height: 16px; } .note b { font-weight: 600; margin-right: 4px; } .note { color: var(--text-fill-color-secondary); } .note b { color: var(--text-fill-color-primary); display: inline; }
.row.drop { background: var(--bex-selection-fill-hover); box-shadow: inset 0 0 0 1px var(--accent-fill-color-default); }
.marq { position: absolute; background: var(--bex-marquee-fill); border: 1px solid var(--bex-marquee-stroke); }`);

// 10. Operations and conflict dialog
const op = (ic, t, sub, pct, right, btns) => `<div class="op"><div class="opl">${icon(ic)}<div class="grow"><div class="cut-off">${t}</div></div>${btns}</div>${pct == null ? '' : s.meter(pct)}<div class="opd num"><span>${sub}</span><span>${right}</span></div></div>`;
const ibs = (...a) => a.map((x) => `<span class="ib" style="width:24px;height:24px">${icon(x, x === 'close' ? 10 : 14)}</span>`).join('');
export const opsFlyout = `<div class="flyout ops" style="right:12px;bottom:32px;width:380px"><div class="oph"><b>File operations</b><span class="grow"></span>${ibs('close')}</div>
${op('extract', 'Extracting vendor-firmware-2.4.1.zip', '812 MB of 1.84 GB, 610 MB/s', 43, 'About 2 seconds left', ibs('pause', 'close'))}
${op('copy', 'Copying 214 items to P:\\releases', 'Waiting for your choice on 3 files', 71, '<a>Choose…</a>', ibs('close'))}
${op('done', 'Moved 12 items to invoices-2026', '148 MB in 0.4 seconds', null, '<a>Undo</a>', ibs('close'))}</div>`;
const conf = [['pdf', 'Rack layout B2 rev 7.pdf', '12/23/2026 8:55 AM', '3.61 MB', '12/18/2026 4:12 PM', '3.58 MB', 'Replace', 'Newer'], ['xlsx', 'Switch inventory (3).xlsx', '12/23/2026 8:12 AM', '486 KB', '12/23/2026 8:30 AM', '491 KB', 'Skip', 'Older'], ['docx', 'Datacenter move runbook.docx', '12/21/2026 3:22 PM', '1.08 MB', '12/21/2026 3:22 PM', '1.08 MB', 'Skip', 'Same']];
add('operations', 'Operation progress and the conflict dialog', downloads({ preview: false, cls: {}, status: s.statusbar(['26 items'], `<span class="st" style="color:var(--text-fill-color-primary)"><span class="meter" style="width:64px"><i style="width:57%"></i></span>2 operations</span>` + freeC) })
  + `<div class="smoke"></div>${opsFlyout}<div class="dialog" style="left:340px;top:150px;width:680px"><div class="top"><h1>Replace or skip files</h1><p>3 files in <b>P:\\releases</b> have the same names as files you’re copying.</p>
<div class="all"><span class="sec">Apply to all</span><span class="btn">Replace</span><span class="btn">Skip</span><span class="btn">Keep both</span><span class="btn">Replace older files</span></div>
<div class="cf hd sec"><span>File</span><span>Copying</span><span>Already there</span><span></span></div>
${conf.map((c) => `<div class="cf"><span class="fn">${file(c[0])}<span class="cut-off">${c[1]}</span></span><span class="num ${c[7] === 'Newer' ? 'new' : ''}">${c[2]}<br><span class="sec">${c[3]}${c[7] === 'Newer' ? ', newer' : ''}</span></span><span class="num ${c[7] === 'Older' ? 'new' : ''}">${c[4]}<br><span class="sec">${c[5]}${c[7] === 'Older' ? ', newer' : c[7] === 'Same' ? ', identical' : ''}</span></span><span class="combo">${c[6]}${icon('chevronDown', 12)}</span></div>`).join('')}</div>
<div class="btns"><span class="btn primary">Continue</span><span class="btn">Decide later</span><span class="btn">Cancel copy</span></div></div>`, `
.ops { padding: 0 0 6px; font-size: 12px; line-height: 16px; } .oph { display: flex; align-items: center; height: 40px; padding: 0 8px 0 14px; font-size: 14px; } .oph b { font-weight: 600; }
.op { padding: 8px 8px 10px 14px; border-top: 1px solid var(--divider-stroke-color-default); } .opl { display: flex; align-items: center; gap: 8px; height: 24px; } .op .meter { margin: 6px 6px 6px 24px; } .opd { display: flex; justify-content: space-between; color: var(--text-fill-color-secondary); padding: 0 6px 0 24px; } .op a { color: var(--accent-text-fill-color-primary); }
.all { display: flex; align-items: center; gap: 8px; margin: 16px 0 12px; } .all .sec { margin-right: 4px; }
.cf { display: grid; grid-template-columns: 1fr 140px 140px 118px; gap: 12px; align-items: center; height: 52px; border-top: 1px solid var(--divider-stroke-color-default); font-size: 12px; line-height: 16px; } .cf.hd { height: 28px; border: 0; } .cf .fn { display: flex; gap: 8px; min-width: 0; align-items: center; } .new { font-weight: 600; } .new .sec { font-weight: 400; }`);

// 11. Settings
const tog = (on) => `<span class="toggle ${on ? 'on' : ''}"></span>`; const combo = (v) => `<span class="combo" style="min-width:176px">${v}${icon('chevronDown', 12)}</span>`;
const setRow = (t, d, c) => `<div class="sr"><div class="grow"><div>${t}</div>${d ? `<div class="sec">${d}</div>` : ''}</div>${c}</div>`;
const pick = (v, on) => `<div class="pick ${on ? 'on' : ''}"><div class="mini ${v}"><i></i><i></i><i></i></div><span>${v === 'top' ? 'Along the top' : 'Down the side'}</span></div>`;
add('settings', 'Settings', s.windowOf({
  top: s.titlebar([...s.TABS.slice(0, 4).map(([k, n]) => [k, n]), ['settings', 'Settings', 'on']]), cmds: '',
  nav: s.navrow({ crumb: `<span style="padding:0 4px 0 6px">${icon('settings')}</span>` + s.crumbs(['Settings']), search: 'Find a setting', up: false }),
  body: `<nav class="setnav">${[['appearance', 'Appearance', 1], ['paneLeft', 'Tabs'], ['folder', 'Files and folders'], ['home', 'Startup'], ['quickLook', 'Preview'], ['cloud', 'S3 locations'], ['terminal', 'Terminal'], ['info', 'About']].map(([i, l, on]) => `<div class="nv ${on ? 'sel' : ''}" style="height:32px;padding-left:12px">${icon(i)}<span>${l}</span></div>`).join('')}</nav><div class="content"><div class="set">
<h2>Appearance</h2><div class="sg">${setRow('Theme', '', combo('Use system setting'))}${setRow('Row height', '28 pixels. Compact is 24, comfortable is 32.', combo('Default'))}${setRow('Animation', 'Follows Accessibility, Visual effects in Windows Settings.', combo('Use system setting'))}</div>
<h2>Tabs</h2><div class="sg"><div class="sr" style="align-items:flex-start"><div class="grow"><div>Tab position</div><div class="sec">You can also switch with Ctrl+Shift+Comma.</div></div><div style="display:flex;gap:16px">${pick('top', true)}${pick('side')}</div></div>${setRow('Show tab names when tabs are down the side', 'Off shows icons only.', tog(true))}</div>
<h2>Files and folders</h2><div class="sg">${setRow('File name extensions', '', tog(true))}${setRow('Hidden items', '', tog(false))}${setRow('Folder sizes', 'Bex counts folders in view when the disk is idle.', tog(true))}${setRow('Ask before moving items to the Recycle Bin', 'Deleting permanently always asks.', tog(false))}</div>
<h2>Startup</h2><div class="sg">${setRow('Open new tabs to', '', combo('Home'))}${setRow('Reopen tabs from last time', '', tog(true))}</div></div></div>`,
  status: '',
}), `
.setnav { width: var(--bex-navpane-width); padding: 4px 8px; flex: none; } .setnav .nv { margin-bottom: 2px; } .set { width: 760px; padding: 16px 24px; font-size: 14px; line-height: 20px; }
.set h2 { font: 600 14px/20px var(--font-text); margin: 16px 0 6px; } .set h2:first-child { margin-top: 0; }
.sg { background: var(--card-background-fill-color-default); border: 1px solid var(--card-stroke-color-default); border-radius: 4px; } .sr { display: flex; align-items: center; gap: 16px; min-height: 52px; padding: 8px 16px; } .sr + .sr { border-top: 1px solid var(--divider-stroke-color-default); } .sr .sec { font-size: 12px; line-height: 16px; }
.pick { text-align: center; font-size: 12px; line-height: 16px; } .mini { width: 120px; height: 72px; margin-bottom: 6px; border-radius: 4px; border: 1px solid var(--control-stroke-color-secondary); background: var(--solid-background-fill-color-base-alt); position: relative; overflow: hidden; } .pick.on .mini { outline: 2px solid var(--accent-fill-color-default); outline-offset: 1px; }
.mini::before { content: ""; position: absolute; background: var(--solid-background-fill-color-quarternary); } .mini.top::before { inset: 14px 0 0 0; } .mini.side::before { inset: 0 0 0 34px; } .mini i { position: absolute; background: var(--control-strong-fill-color-disabled); border-radius: 2px; }
.mini.top i { height: 6px; width: 26px; top: 5px; left: 5px; } .mini.top i + i { left: 35px; } .mini.top i + i + i { left: 65px; } .mini.side i { height: 6px; width: 24px; left: 5px; top: 7px; } .mini.side i + i { top: 18px; } .mini.side i + i + i { top: 29px; }`);

// 12. Command palette
const pc = (ic, l, k, on) => `<div class="pi ${on ? 'on' : ''}">${icon(ic)}<span>${l}</span><span class="ac">${k}</span></div>`;
add('command-palette', 'Command palette', downloads({ cls: { 'Rack layout B2 rev 7.pdf': 'sel first last inactive' } }) + `<div class="flyout pal"><div class="pin">${icon('search')}<span>term<span class="caret"></span></span></div>
${pc('terminal', 'Open <b>term</b>inal here', 'Ctrl+`', true)}${pc('terminal', 'New <b>term</b>inal tab: Command Prompt', '')}${pc('terminal', 'New <b>term</b>inal tab: PowerShell', '')}${pc('settings', '<b>Term</b>inal settings', '')}</div>`, `
.pal { left: 420px; top: 44px; width: 600px; padding: 0 0 4px; } .pin { height: 44px; display: flex; align-items: center; gap: 12px; padding: 0 16px; border-bottom: 1px solid var(--divider-stroke-color-default); margin-bottom: 4px; }
.pi { height: 36px; margin: 0 4px; padding: 0 12px; display: flex; align-items: center; gap: 12px; border-radius: 4px; } .pi b { font-weight: 600; } .pi .ac { margin-left: auto; font-size: 12px; color: var(--text-fill-color-secondary); } .pi.on { background: var(--bex-selection-fill); }`);

// 13. The card of the first start: five windows of 1180 x 760 and one of 640 x 560, on one page
const caps = '<span class="caps"><kbd>Win</kbd><kbd>E</kbd></span>';
const ask = (glyph, title, text, yes, cls = '') => `<div class="ask"><div class="glyph">${glyph}</div><div class="say"><b>${title}</b><p>${text}</p></div><div class="yes"><span class="btn ${cls}">${yes}</span></div></div>`;
const offer = (rows, no) => `<section class="offer"><div class="asks">${rows.join('')}</div><div class="no"><span class="btn">${no}</span></div></section>`;
const honest = 'It changes Windows for you only. The taskbar’s File Explorer button opens Bex too, the one in Start doesn’t. On a company PC, ask IT first: security software may report it.';
const winE = ask(caps, 'Win+E can open Bex instead of File Explorer.', honest, 'Open Bex with Win+E', 'primary');
const cards = {
  ask: offer([winE], 'Not now'),
  yes: offer([ask(caps, 'Win+E opens Bex now.', 'So does the File Explorer button on the taskbar. Undo this here, or later in Settings, Startup. Turn it off there before you delete bex.exe, or Win+E stops working.', 'Undo')], 'Close'),
  other: offer([ask(caps, 'Win+E opens Files.App.Launcher.exe now. It can open Bex instead.', honest, 'Open Bex with Win+E', 'primary')], 'Not now'),
  share: offer([ask(caps, 'Win+E can open Bex once bex.exe is on this PC.', 'It runs from \\\\files01\\tools now. From there Win+E would be slow, and do nothing while the network is away. Copy bex.exe to a folder on this PC and start it there: Bex then asks again.', 'Show bex.exe')], 'Not now'),
  two: offer([winE, ask(file('folder', 28), 'Folders from other apps can open in Bex too.', 'Words, rules and the button of this row are not decided. It shows only that a second row has a place.', 'Open folders from other apps in Bex')], 'Not now'),
};
const emptyPane = '<aside class="preview"><div class="none sec">Select a file to preview it.</div></aside>';
const newHome = `<div class="home">
<h2>${icon('chevronDown', 12)}Drives</h2><div class="drv">${drv.map(([k, n, p, f]) => `<div class="dr">${file(k, 40)}<div class="grow"><div>${n}</div>${s.meter(p, 'big')}<div class="sec num">${f}</div></div></div>`).join('')}</div>
<h2>${icon('chevronDown', 12)}Pinned</h2><div class="pins">${pins.slice(0, 4).map(([k, n, p]) => `<div class="pn">${file(k, 32)}<div class="grow"><div class="cut-off">${n}</div><div class="sec cut-off">${p}</div></div></div>`).join('')}</div>
<h2>${icon('chevronDown', 12)}Recent</h2><div class="sec" style="padding:4px 8px">Files you open will show up here.</div></div>`;
const under = (main, card) => `<div class="content over"><div class="upper">${main}</div>${card}</div>`;
const homeAt = (card) => s.windowOf({
  top: s.titlebar([['home', 'Home', 'on']]), cmds: s.folderCommands({ sel: false, preview: true }),
  nav: s.navrow({ crumb: `<span style="padding:0 4px 0 6px">${icon('home')}</span>` + s.crumbs(['Home']), search: 'Search Home', up: false }),
  body: s.navpane('Home') + under(newHome + emptyPane, card), status: s.statusbar(['3 drives', '4 pinned'], '', false),
});
const folderAt = (card, small = false) => s.windowOf({
  top: s.titlebar(small ? [['downloads', 'Downloads', 'on'], ['folder', 'Releases']] : s.TABS.slice(0, 3)),
  nav: small ? `<div class="navrow"><span class="ib">${icon('paneLeft')}</span><span class="ib">${icon('back')}</span><span class="ib off">${icon('forward')}</span><span class="ib">${icon('up')}</span><span class="ib">${icon('refresh')}</span><div class="field grow">${downloadsCrumb}<span class="grow"></span><span class="crumb-sep">${icon('chevronDown', 12)}</span></div><span class="ib">${icon('search')}</span></div>` : downloadsNav,
  cmds: small ? s.folderCommands({ preview: false }).replace(/<span>(New|Sort|View|Preview)<\/span>/g, '') : s.folderCommands({ preview: true }),
  body: (small ? '' : s.navpane()) + under(listBox(s.listOf(s.D, small ? {} : pdfSel), { thumb: [32, 150], cols: small ? 'minmax(0,1fr) 148px 76px' : 'minmax(0,1fr) 146px 76px', names: [['Name'], ['Date modified'], ['Size', 'r']] }).replace(/(<div class="row [^"]*"><div class="name">.*?<\/div><div>[^<]*<\/div>)<div>[^<]*<\/div>/g, '$1') + (small ? '' : s.previewPane), card),
  status: small ? s.statusbar(['26 items'], freeC) : status1,
});
sizes['first-start'] = '2456,2472';
add('first-start', 'The card at the first start', `<div class="sheet">${[
  ['The first start, asking', homeAt(cards.ask)],
  ['After “Open Bex with Win+E”', homeAt(cards.yes)],
  ['Another program has Win+E, on a PC that knew an older Bex', folderAt(cards.other)],
  ['bex.exe runs from a network share', homeAt(cards.share)],
  ['With a second row, later', folderAt(cards.two)],
  ['640 wide', folderAt(cards.ask, true), 'small'],
].map(([t, w, c = '']) => `<figure class="${c}"><figcaption>${t}</figcaption><div class="frame">${w}</div></figure>`).join('')}</div>`, `
body { width: 2456px; height: 2472px; background: #fff; } [data-theme="dark"] body { background: #000; }
.sheet { display: grid; grid-template-columns: 1180px 1180px; gap: 24px 32px; padding: 24px 32px; } figcaption { font: 600 14px/20px var(--font-text); height: 32px; }
.frame { width: 1180px; height: 760px; overflow: hidden; border-radius: 8px; background: #d5dae4; box-shadow: 0 0 0 1px var(--surface-stroke-color-default); } [data-theme="dark"] .frame { background: #0c0f15; }
.small .frame { width: 640px; height: 560px; }
.none { margin: auto; }
.home { flex: 1; min-width: 0; padding: 8px 12px; } .home h2 { font: 600 14px/20px var(--font-text); display: flex; align-items: center; gap: 8px; height: 36px; padding-left: 8px; }
.drv, .pins { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 4px; padding-left: 8px; margin-bottom: 8px; }
.dr, .pn { display: flex; align-items: center; gap: 12px; padding: 8px; border-radius: 4px; min-width: 0; } .meter.big { height: var(--bex-meter-height-large); border-radius: 4px; margin: 5px 0 4px; }
.content.over { flex-direction: column; background: none; } .upper { background: var(--layer-fill-color-default); flex: 1; min-height: 0; display: flex; }
.offer { flex: none; display: flex; align-items: flex-start; gap: 8px; padding: 12px 16px; border-top: 1px solid var(--divider-stroke-color-default); }
.asks { flex: 1; min-width: 0; display: grid; grid-template-columns: max-content minmax(0, 1fr) max-content; gap: 12px 0; }
.ask { display: contents; } .glyph { padding-right: 16px; } .say { max-width: 640px; } .say b { font: 600 14px/20px var(--font-text); display: block; } .say p { margin-top: 2px; color: var(--text-fill-color-secondary); }
.yes { padding-left: 24px; } .yes .btn { width: 100%; }
.caps { display: flex; gap: 4px; } .caps kbd { height: 28px; min-width: 28px; padding: 0 7px; display: grid; place-items: center; border-radius: 4px; font: 600 12px/16px var(--font-small); background: var(--control-fill-color-default); border: 1px solid var(--control-stroke-color-default); border-bottom: 2px solid var(--control-strong-stroke-color-default); }
.small .offer { display: grid; grid-template-columns: max-content max-content 1fr; } .small .asks, .small .ask { display: contents; }
.small .say { grid-column: 2 / 4; } .small .yes { grid-column: 2; padding: 0; } .small .no { grid-column: 3; } .small .glyph { padding-right: 8px; }`);
