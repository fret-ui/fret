for (const [selector, width] of [['.sidebar', 820], ['.outline', 1120]]) {
  const panel = document.querySelector(selector);
  const compact = matchMedia('(max-width: ' + width + 'px)');
  const sync = () => { panel.open = !compact.matches; };
  compact.addEventListener('change', sync);
  sync();
  panel.addEventListener('click', (event) => {
    if (compact.matches && event.target.closest('a')) panel.open = false;
  });
}
const links = [...document.querySelectorAll('.outline a')];
const headings = links.map((a) => document.getElementById(decodeURIComponent(a.hash.slice(1))));
let current;
function markSection() {
  const index = headings.findLastIndex((heading) => heading.getBoundingClientRect().top <= 110);
  const active = links[Math.max(index, 0)];
  if (current === active) return;
  current?.removeAttribute('aria-current');
  current = active;
  current?.setAttribute('aria-current', 'location');
}
window.addEventListener('scroll', markSection, {passive: true});
markSection();
for (const button of document.querySelectorAll('.example button')) {
  button.addEventListener('click', async () => {
    const code = button.closest('.example').querySelector('code');
    try {
      await navigator.clipboard.writeText(code.textContent);
      button.textContent = 'Copied';
    } catch {
      window.getSelection().selectAllChildren(code);
      button.textContent = 'Selected';
    }
    setTimeout(() => { button.textContent = 'Copy'; }, 1500);
  });
}
