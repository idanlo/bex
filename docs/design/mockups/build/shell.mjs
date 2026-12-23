import { icon, file } from './icons.mjs';

export const page = (title, inner, css = '') => `<!doctype html>
<html lang="en" data-theme="light">
<head>
<meta charset="utf-8">
<title>${title}</title>
<link rel="stylesheet" href="tokens.css">
<link rel="stylesheet" href="bex.css">
<!-- Dark: open this file with #dark at the end of the address. -->
<script>if (location.hash === '#dark') document.documentElement.dataset.theme = 'dark';</script>${css ? `\n<style>${css}</style>` : ''}
</head>
<body>
${inner}
</body>
</html>
`;

const tabIcon = { storage: () => icon('storage'), home: () => icon('home'), terminal: () => icon('terminal'), settings: () => icon('settings') };
export const tabGlyph = (k) => (tabIcon[k] ? tabIcon[k]() : file(k));

export const captions = `<div class="captions"><span>${icon('minimize', 12)}</span><span>${icon('maximize', 12)}</span><span>${icon('close', 12)}</span></div>`;

export const titlebar = (tabs) => `<div class="titlebar">
${tabs.map(([k, name, cls = '']) => `  <div class="tab ${cls}" role="tab"><span>${tabGlyph(k)}</span><span class="grow cut-off">${name}</span><span class="close">${icon('close', 12)}</span></div>`).join('\n')}
  <div class="tab-button">${icon('add', 14)}</div><div class="tab-button">${icon('chevronDown', 14)}</div>
  ${captions}
</div>`;

export const crumbs = (parts, last = '') => parts.map((p, i) => `<span class="crumb">${p}</span>${i < parts.length - 1 ? `<span class="crumb-sep">${icon('chevronRight', 12)}</span>` : ''}`).join('') + last;

export const navrow = ({ crumb, search, up = true, fwd = false, extra = '' }) => `<div class="navrow">
  <span class="ib">${icon('back')}</span><span class="ib ${fwd ? '' : 'off'}">${icon('forward')}</span><span class="ib ${up ? '' : 'off'}">${icon('up')}</span><span class="ib">${icon('refresh')}</span>
  <div class="field grow">${crumb}<span class="grow"></span><span class="crumb-sep">${icon('chevronDown', 12)}</span></div>
  <div class="field search">${icon('search', 14)}<span class="cut-off">${search}</span></div>${extra}
</div>`;

const b = (ic, label = '', { off = false, chev = false, on = false, cls = '' } = {}) => `<span class="cb ${off ? 'off' : ''} ${on ? 'on' : ''} ${cls}">${icon(ic)}${label ? `<span>${label}</span>` : ''}${chev ? `<span class="chev">${icon('chevronDown', 12)}</span>` : ''}</span>`;
export const cb = b;
export const bar = `<span class="divider-v"></span>`;
export const folderCommands = ({ sel = true, archive = false, preview = true, viewOn = false } = {}) => `<div class="cmdbar">
  ${b('add', 'New', { chev: true })}${bar}
  ${b('cut', '', { off: !sel })}${b('copy', '', { off: !sel })}${b('paste')}${b('rename', '', { off: !sel })}${b('share', '', { off: !sel })}${b('delete', '', { off: !sel })}${bar}
  ${b('sort', 'Sort', { chev: true })}${b('view', 'View', { chev: true, on: viewOn })}${archive ? bar + b('extract', 'Extract', { chev: true }) : ''}${b('more')}
  <span class="grow"></span>${b('paneRight', 'Preview', { on: preview })}
</div>`;

const nv = (ic, label, { sel = '', tw = '', ind = 0, right = '' } = {}) => `<div class="nv ${sel === label ? 'sel' : ''}" style="padding-left:${4 + ind}px"><span class="tw">${tw ? icon(tw, 12) : ''}</span>${ic}<span class="cut-off">${label}</span>${right}</div>`;
export const meter = (pct, big = '') => `<div class="meter ${pct >= 90 ? 'full' : ''} ${big}"><i style="width:${pct}%"></i></div>`;
const drive = (ic, label, free, pct, sel) => `<div class="nv drive ${sel === label ? 'sel' : ''}" style="padding-left:20px"><span class="tw">${icon('chevronRight', 12)}</span>${file(ic)}<div class="grow"><div style="display:flex;gap:8px;margin-bottom:3px"><span class="cut-off">${label}</span><span class="free">${free}</span></div>${meter(pct)}</div></div>`;
const head = (label, open = true) => `<div class="nv head"><span class="tw">${icon(open ? 'chevronDown' : 'chevronRight', 12)}</span><span>${label}</span></div>`;

export const navpane = (sel = 'Downloads') => `<nav class="navpane">
${nv(icon('home'), 'Home', { sel })}
${head('Pinned')}
${[['desktop', 'Desktop'], ['downloads', 'Downloads'], ['documents', 'Documents'], ['pictures', 'Pictures'], ['folder', 'Vendor drops'], ['folder', 'Releases']].map(([k, l]) => nv(file(k), l, { sel, ind: 16 })).join('\n')}
${head('This PC')}
${drive('windrive', 'Local Disk (C:)', '71 GB free', 85, sel)}
${drive('drive', 'Data (D:)', '1.1 TB free', 38, sel)}
${drive('netdrive', 'Projects (P:)', '96 GB free', 95, sel)}
${head('S3')}
${nv(file('bucket'), 'backups-prod', { sel, ind: 16, tw: 'chevronRight' })}
${nv(file('bucket'), 'build-artifacts', { sel, ind: 16, tw: 'chevronRight' })}
${nv(icon('add'), 'Add S3 location…', { sel, ind: 16 })}
${head('Network', false)}
</nav>`;

export const COLS = 'minmax(0,1fr) 156px 184px 92px';
export const columns = (cols, sortIndex = 1, dir = 'chevronDown') => `<div class="cols">${cols.map((c, i) => `<div class="${c[1] || ''}">${c[0]}${i === sortIndex ? icon(dir, 12) : ''}</div>`).join('')}</div>`;
export const row = (r, cls = '') => `<div class="row ${cls} ${r[5] || ''}"><div class="name">${file(r[0])}<span class="cut-off">${r[1]}</span></div><div>${r[2]}</div><div>${r[3]}</div><div class="r">${r[4]}</div></div>`;
export const group = (label, n) => `<div class="group">${icon('chevronDown', 12)}<b>${label}</b><span class="sec num">${n}</span></div>`;
export const statusbar = (left, right = '', toggles = true) => `<div class="statusbar">${left.map((x) => `<span>${x}</span>`).join('')}<span class="grow"></span>${right}${toggles ? `<span class="st" style="gap:2px"><span class="cb on" style="height:20px;min-width:24px;padding:0 4px">${icon('view', 14)}</span><span class="cb" style="height:20px;min-width:24px;padding:0 4px">${icon('grid', 14)}</span></span>` : ''}</div>`;

export const TABS = [['downloads', 'Downloads', 'on'], ['folder', 'Releases'], ['bucket', 'nightly'], ['terminal', 'PowerShell'], ['storage', 'Storage (C:)']];
export const tabsOn = (i) => TABS.map(([k, n], j) => [k, n, j === i ? 'on' : '']);

// A folder at work: 26 items in Downloads, 12/23/2026.
export const D = {
  'Today': [
    ['zip', 'vendor-firmware-2.4.1.zip', '12/23/2026 9:42 AM', 'Compressed (zipped) Folder', '1.84 GB'],
    ['pptx', 'Q4 capacity review.pptx', '12/23/2026 9:18 AM', 'PowerPoint Presentation', '14.2 MB'],
    ['pdf', 'Rack layout B2 rev 7.pdf', '12/23/2026 8:55 AM', 'PDF Document', '3.61 MB'],
    ['xlsx', 'Switch inventory (3).xlsx', '12/23/2026 8:12 AM', 'Excel Worksheet', '486 KB'],
  ],
  'Yesterday': [
    ['folder', 'site-backup-logs', '12/22/2026 4:31 PM', 'File folder', '8.42 GB'],
    ['zip', 'site-backup-logs.7z', '12/22/2026 4:26 PM', '7Z File', '612 MB'],
    ['img', 'Screenshot 2026-12-22 141907.png', '12/22/2026 2:19 PM', 'PNG File', '1.27 MB'],
    ['msi', 'node-v24.12.0-arm64.msi', '12/22/2026 11:03 AM', 'Windows Installer Package', '29.8 MB'],
    ['json', 'grafana-dashboard-export.json', '12/22/2026 10:47 AM', 'JSON File', '212 KB'],
  ],
  'Earlier this week': [
    ['iso', 'ubuntu-24.04.3-live-server-arm64.iso', '12/21/2026 5:58 PM', 'Disc Image File', '2.71 GB'],
    ['docx', 'Datacenter move runbook.docx', '12/21/2026 3:22 PM', 'Word Document', '1.08 MB'],
    ['txt', 'ups-battery-readings.csv', '12/21/2026 1:40 PM', 'CSV File', '74.6 KB'],
    ['folder', 'invoices-2026', '12/21/2026 9:15 AM', 'File folder', '148 MB'],
  ],
  'Last week': [
    ['exe', 'PuTTY-0.83-installer.exe', '12/18/2026 6:02 PM', 'Application', '3.72 MB'],
    ['mp4', 'All hands 2026-12-17.mp4', '12/17/2026 5:10 PM', 'MP4 File', '1.36 GB'],
    ['pdf', 'PO-20461 signed.pdf', '12/17/2026 11:29 AM', 'PDF Document', '842 KB'],
    ['zip', 'fonts-archive.zip', '12/16/2026 2:44 PM', 'Compressed (zipped) Folder', '96.3 MB'],
    ['log', 'robocopy-files01.log', '12/16/2026 7:30 AM', 'Text Document', '18.9 MB'],
    ['html', 'license-report.html', '12/15/2026 4:05 PM', 'HTML Document', '331 KB'],
  ],
  'Earlier this month': [
    ['vhdx', 'win-build-template.vhdx', '12/11/2026 6:40 PM', 'Hard Disk Image File', '21.3 GB'],
    ['xlsx', 'On-call rota Q1.xlsx', '12/10/2026 10:21 AM', 'Excel Worksheet', '58.2 KB'],
    ['folder', 'rack-photos', '12/9/2026 3:15 PM', 'File folder', '1.94 GB'],
    ['zip', 'rack-photos.zip', '12/9/2026 3:11 PM', 'Compressed (zipped) Folder', '1.91 GB'],
    ['exe', 'WinSCP-6.5.3-Setup.exe', '12/8/2026 9:04 AM', 'Application', '11.6 MB'],
    ['pdf', 'Leaf-spine primer.pdf', '12/4/2026 1:37 PM', 'PDF Document', '6.20 MB'],
    ['txt', 'vlan-map.txt', '12/2/2026 8:48 AM', 'Text Document', '9.41 KB'],
  ],
};
export const listOf = (data, cls = {}) => Object.entries(data).map(([g, rows]) => group(g, rows.length) + rows.map((r) => row(r, cls[r[1]] || '')).join('\n')).join('\n');

const rackU = (x, name, units) => { let y = 14; return `<g><text x="${x}" y="9" font-size="7" font-weight="600">${name}</text>${units.map(([h, c, t]) => { const r = `<rect x="${x}" y="${y}" width="58" height="${h}" fill="${c}" stroke="#777" stroke-width=".5"/>${t ? `<text x="${x + 4}" y="${y + h / 2 + 1.8}" font-size="5">${t}</text>` : ''}`; y += h; return r; }).join('')}</g>`; };
export const pdfPage = `<div class="page"><h1>Rack layout, room B2</h1><div style="color:#5a5a5a">Revision 7, 18 December 2026</div>
<svg width="100%" viewBox="0 0 270 166" style="margin:12px 0 4px" font-family="Segoe UI, system-ui" fill="#222">
${rackU(0, 'B2-01', [[9, '#dfe5ea', 'Patch panel'], [9, '#dfe5ea', 'Patch panel'], [11, '#c9dcef', 'Core switch A'], [11, '#c9dcef', 'Core switch B'], [36, '#fff', ''], [22, '#e9e2cf', 'Firewall pair'], [46, '#d8d8d8', 'UPS 6 kVA']])}
${rackU(70, 'B2-02', [[9, '#dfe5ea', 'Patch panel'], [11, '#c9dcef', 'Access switch'], [20, '#cfe5d6', 'Hypervisor 1'], [20, '#cfe5d6', 'Hypervisor 2'], [20, '#cfe5d6', 'Hypervisor 3'], [18, '#fff', ''], [46, '#d8d8d8', 'UPS 6 kVA']])}
${rackU(140, 'B2-03', [[9, '#dfe5ea', 'Patch panel'], [11, '#c9dcef', 'Access switch'], [40, '#e6d3e8', 'Storage shelf 1'], [40, '#e6d3e8', 'Storage shelf 2'], [44, '#fff', '']])}
${rackU(210, 'B2-04', [[9, '#dfe5ea', 'Patch panel'], [11, '#c9dcef', 'Access switch'], [24, '#e9e2cf', 'Tape library'], [100, '#fff', 'Reserved']])}
</svg>
<h2>Power per rack</h2>
<table><tr><th>Rack</th><th>Feed A</th><th>Feed B</th><th>Headroom</th></tr><tr><td>B2-01</td><td>2.1 kW</td><td>2.0 kW</td><td>38%</td></tr><tr><td>B2-02</td><td>3.4 kW</td><td>3.3 kW</td><td>16%</td></tr><tr><td>B2-03</td><td>2.8 kW</td><td>2.8 kW</td><td>24%</td></tr><tr><td>B2-04</td><td>0.6 kW</td><td>0.6 kW</td><td>82%</td></tr></table>
<h2>Changes since revision 6</h2><div>Storage shelf 2 moved from B2-04 to B2-03. Units 1 to 20 in B2-04 stay reserved for the January delivery.</div></div>`;

export const previewPane = `<aside class="preview">
<header>${file('pdf')}<b class="cut-off grow">Rack layout B2 rev 7.pdf</b><span class="sec num">1 of 6</span><span class="ib">${icon('openNew')}</span></header>
<div class="stage">${pdfPage}<div class="page" style="height:200px"><h2 style="margin-top:0">Cable schedule</h2><table><tr><th>From</th><th>To</th><th>Type</th><th>Length</th></tr><tr><td>B2-01 U40</td><td>B2-02 U41</td><td>OM4 duplex</td><td>3 m</td></tr><tr><td>B2-01 U39</td><td>B2-03 U41</td><td>OM4 duplex</td><td>5 m</td></tr></table></div></div>
<dl class="facts"><dt>Pages</dt><dd>6, A4 portrait</dd><dt>Author</dt><dd>Facilities</dd><dt>Date created</dt><dd>12/18/2026 4:12 PM</dd></dl>
</aside>`;

export const COLNAMES = [['Name'], ['Date modified'], ['Type'], ['Size', 'r']];
export const windowOf = ({ top, nav, cmds, body, status }) => `<div class="window">
${top}
<div class="commanding">
${nav}
${cmds}
<div class="body">
${body}
</div>
${status}
</div>
</div>`;
