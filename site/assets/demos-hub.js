(() => {
  const bar = document.getElementById('demo-filter');
  const groups = bar.querySelectorAll('[data-group]');
  const cards = document.querySelectorAll('#demo-grid .demo-card');
  const count = document.getElementById('filter-count');
  const empty = document.getElementById('filter-empty');
  const filters = {category: 'all', backend: 'all'};

  function update() {
    for (const group of groups) {
      for (const option of group.querySelectorAll('[data-filter]')) {
        option.setAttribute('aria-pressed', String(option.dataset.filter === filters[group.dataset.group]));
      }
    }
    let visible = 0;
    for (const card of cards) {
      const {category, backend} = card.dataset;
      const matchesCategory = filters.category === 'all' || filters.category === category;
      const matchesRuntime = filters.backend === 'all' || filters.backend === backend ||
        (backend === 'both' && filters.backend !== 'native');
      card.hidden = !matchesCategory || !matchesRuntime;
      if (!card.hidden) visible++;
    }
    count.textContent = visible + (visible === 1 ? ' showcase' : ' showcases');
    empty.hidden = visible !== 0;
  }

  for (const group of groups) {
    group.addEventListener('click', (event) => {
      const option = event.target.closest('[data-filter]');
      if (!option) return;
      filters[group.dataset.group] = option.dataset.filter;
      update();
    });
  }
  document.getElementById('reset-filters').addEventListener('click', () => {
    filters.category = filters.backend = 'all';
    update();
    bar.querySelector('button').focus();
  });
  update();
  bar.hidden = false;

  const status = document.getElementById('copy-status');
  function announce(message) {
    status.textContent = '';
    requestAnimationFrame(() => { status.textContent = message; });
  }
  for (const button of document.querySelectorAll('.copy-command')) {
    const code = button.parentElement.querySelector('code');
    const title = button.closest('article').querySelector('h2, h3').textContent;
    button.setAttribute('aria-label', 'Copy command for ' + title);
    let timer;
    button.addEventListener('click', async () => {
      clearTimeout(timer);
      try {
        await navigator.clipboard.writeText(code.textContent);
        button.textContent = 'Copied';
        announce('Copied command for ' + title);
      } catch {
        window.getSelection()?.selectAllChildren(code);
        button.textContent = 'Selected';
        announce('Clipboard unavailable. Copy the selected command manually.');
      }
      timer = setTimeout(() => { button.textContent = 'Copy'; }, 2000);
    });
    button.hidden = false;
  }

  for (const capture of document.querySelectorAll('[data-still-capture]')) {
    const showStill = () => {
      if (!capture.naturalWidth) return;
      const still = document.createElement('canvas');
      still.width = capture.naturalWidth;
      still.height = capture.naturalHeight;
      const context = still.getContext('2d');
      if (!context) return;
      context.drawImage(capture, 0, 0);
      still.setAttribute('role', 'img');
      still.setAttribute('aria-label', capture.alt);
      capture.replaceWith(still);
    };
    if (capture.complete) showStill();
    else capture.addEventListener('load', showStill, { once: true });
  }
})();
