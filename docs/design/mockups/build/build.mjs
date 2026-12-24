// node build.mjs            writes the HTML next to tokens.css
// node build.mjs --render   also renders <name>.light.png and <name>.dark.png with the installed Chrome
import { writeFileSync, mkdtempSync, rmSync } from 'node:fs';
import { execFileSync } from 'node:child_process';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { screens, sizes } from './screens.mjs';
const out = join(dirname(fileURLToPath(import.meta.url)), '..');
const only = process.argv.slice(2).filter((a) => !a.startsWith('--'));
const names = Object.keys(screens).filter((n) => !only.length || only.includes(n));
for (const n of names) writeFileSync(join(out, `${n}.html`), screens[n]);
if (process.argv.includes('--render')) {
  const chrome = process.env.CHROME || '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome';
  const profile = mkdtempSync(join(tmpdir(), 'bex-mockups-'));
  for (const n of names) for (const t of ['light', 'dark']) {
    execFileSync(chrome, ['--headless=new', '--hide-scrollbars', '--no-first-run', '--disable-sync', `--window-size=${sizes[n] ?? '1440,900'}`, `--user-data-dir=${profile}`, `--screenshot=${join(out, `${n}.${t}.png`)}`, `file://${join(out, `${n}.html`)}#${t}`], { stdio: 'ignore', timeout: 60000 });
  }
  rmSync(profile, { recursive: true, force: true });
}
console.log(names.join('\n'));
