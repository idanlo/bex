// The page is whole without this file. It adds two things.

// 1. The pictures of the other tabs are fetched when the page has loaded and is idle, so that a click does not wait.
const folder = document.querySelector('.folder');
const fetchSheets = () => folder.querySelectorAll('.sheet img').forEach((img) => { img.loading = 'eager'; });
const whenIdle = window.requestIdleCallback ?? setTimeout;
window.addEventListener('load', () => { if (!navigator.connection?.saveData) whenIdle(fetchSheets); });
folder.addEventListener('pointerover', fetchSheets, { once: true });
folder.addEventListener('focusin', fetchSheets, { once: true });

// 2. The bars of the speed table run once when they are first seen, and again on request.
//    Each fills in exactly the time it stands for, with its name on the tip and the number at the end. With reduced motion they are simply there.
const table = document.querySelector('.speed table');
const play = document.querySelector('.play');
const calm = window.matchMedia('(prefers-reduced-motion: reduce)');

const runs = [...table.querySelectorAll('td')].flatMap((cell) => {
  const ms = Number(cell.style.getPropertyValue('--to'));
  const timing = { duration: ms, delay: 400, fill: 'backwards' };
  const bar = cell.querySelector('i').animate({ clipPath: ['inset(0 100% 0 0)', 'inset(0)'] }, timing);
  const words = cell.querySelector(':scope > span').animate({ marginLeft: ['var(--start)', '0px'] }, timing);
  const number = cell.querySelector('.ms').animate({ opacity: [0, 0] }, timing);
  return [bar, words, number];
});
const run = () => runs.forEach((one) => { one.currentTime = 0; one.play(); });
const finish = () => runs.forEach((one) => one.finish());

const settle = () => {
  play.hidden = calm.matches;
  if (calm.matches) finish();
};
runs.forEach((one) => one.pause());
settle();
calm.addEventListener('change', settle);
window.addEventListener('beforeprint', finish);
play.addEventListener('click', run);

// The middle row, not the table: on a phone held sideways the table is taller than the screen.
if (!calm.matches) {
  const seen = new IntersectionObserver((entries) => {
    if (!entries.some((entry) => entry.isIntersecting)) return;
    seen.disconnect();
    run();
  }, { threshold: 0.9 });
  seen.observe(table.querySelector('tbody tr:nth-child(2)'));
}
