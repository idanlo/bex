// The page is whole without this file. It adds two things.

// 1. The pictures of the other tabs are fetched when somebody reaches for the tabs, so that a click does not wait.
const folder = document.querySelector('.folder');
const fetchSheets = () => folder.querySelectorAll('.sheet img').forEach((img) => { img.loading = 'eager'; });
folder.addEventListener('pointerover', fetchSheets, { once: true });
folder.addEventListener('focusin', fetchSheets, { once: true });

// 2. The bars of the speed table can be played: each fills in exactly the time it stands for.
const play = document.querySelector('.play');
const calm = window.matchMedia('(prefers-reduced-motion: reduce)');
const bars = document.querySelectorAll('.speed-chart td');
const show = () => { play.hidden = calm.matches; };
show();
calm.addEventListener('change', show);

play.addEventListener('click', () => {
  for (const cell of bars) {
    const ms = Number(cell.style.getPropertyValue('--to'));
    const timing = { duration: ms, delay: 400, fill: 'backwards' };
    cell.querySelector('i').animate({ clipPath: ['inset(0 100% 0 0)', 'inset(0)'] }, timing);
    cell.querySelector('span').animate({ opacity: [0, 0] }, timing);
  }
});
