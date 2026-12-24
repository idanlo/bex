// The page is whole without this file.

// 1. The pictures of the other tabs come when the page is idle, so that a click does not wait.
const folder = document.querySelector('.folder');
const fetchSheets = () => folder.querySelectorAll('.sheet img').forEach((img) => { img.loading = 'eager'; });
const whenIdle = window.requestIdleCallback ?? setTimeout;
window.addEventListener('load', () => { if (!navigator.connection?.saveData) whenIdle(fetchSheets); });
folder.addEventListener('pointerover', fetchSheets, { once: true });
folder.addEventListener('focusin', fetchSheets, { once: true });

// 2. The bars run once when they are first seen, and again on request, each in exactly the time it stands for.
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
const run = (some) => some.forEach((one) => { one.currentTime = 0; one.play(); });
const finish = () => runs.forEach((one) => one.finish());

const settle = () => {
  play.hidden = calm.matches;
  if (calm.matches) finish();
};
runs.forEach((one) => one.pause());
settle();
calm.addEventListener('change', settle);
window.addEventListener('beforeprint', finish);
play.addEventListener('click', () => run(runs));

// On a phone each row runs when it is seen. Elsewhere all run with the middle one.
if (!calm.matches) {
  const phone = matchMedia('(max-width: 40em)').matches;
  const seen = new IntersectionObserver((entries) => entries.forEach(({ isIntersecting, target }) => {
    if (!isIntersecting) return;
    seen.unobserve(target);
    run(phone ? runs.filter((one) => target.contains(one.effect.target)) : runs);
  }), { threshold: 0.9 });
  table.querySelectorAll(phone ? 'tbody tr' : 'tbody tr:nth-child(2)').forEach((row) => seen.observe(row));
}

// 3. On a phone a button shares the address of this page, or copies it.
const status = document.querySelector('[role=status]');
const address = document.querySelector('meta[property="og:url"]').content;
const touch = matchMedia('(hover: none) and (pointer: coarse)').matches && !/Windows/.test(navigator.userAgent);
if (touch && (navigator.share || navigator.clipboard)) {
  document.querySelectorAll('.send').forEach((send) => {
    const label = send.textContent;
    const say = (text) => {
      send.textContent = status.textContent = text;
      setTimeout(() => { send.textContent = label; status.textContent = ''; }, 4000);
    };
    const copy = () => navigator.clipboard.writeText(address)
      .then(() => say('Link copied'))
      .catch(() => {
        // Text, so that it can be selected.
        const line = document.createElement('div');
        line.className = 'send';
        line.textContent = status.textContent = address;
        send.replaceWith(line);
      });
    send.hidden = false;
    send.addEventListener('click', () => {
      if (!navigator.share) return copy();
      navigator.share({ title: document.title, url: address }).catch((error) => { if (error.name !== 'AbortError') copy(); });
    });
  });
}

// 4. The steps for Edge are for the PC: a phone gets them folded.
const keep = document.querySelector('#keep');
const link = document.querySelector('a[href="#keep"]');
const narrow = matchMedia('(max-width: 40em)');
let more;
const unfold = (open) => { more?.setAttribute('aria-expanded', open); keep.toggleAttribute('data-folded', !open); };
const follow = () => { if (location.hash === '#keep') { unfold(true); keep.scrollIntoView(); } };
const fold = () => {
  const at = keep.firstChild.data.indexOf('Point at');
  if (more || !narrow.matches || at < 0) return;
  const how = document.createElement('span');
  how.id = 'keep-how';
  keep.firstChild.splitText(at);
  how.append(...[...keep.childNodes].slice(1));
  more = document.createElement('button');
  more.className = 'more';
  more.textContent = link.textContent;
  more.setAttribute('aria-controls', how.id);
  more.addEventListener('click', () => unfold(keep.hasAttribute('data-folded')));
  keep.append(more, how);
  unfold(false);
};
fold();
follow();
narrow.addEventListener('change', fold);
window.addEventListener('hashchange', follow);
link.addEventListener('click', () => unfold(true));

// Safari shows :active only on pages that listen for touches.
document.addEventListener('touchstart', () => {}, { passive: true });
