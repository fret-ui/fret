/* Fret Site — Shared Light/Dark Theme Toggle, Sticky Header Hairline & Lightbox */
(() => {
  const STORAGE_KEY = 'fret-site-theme';
  const root = document.documentElement;
  const darkQuery = window.matchMedia ? window.matchMedia('(prefers-color-scheme: dark)') : null;
  const reducedMotion = () => window.matchMedia && window.matchMedia('(prefers-reduced-motion: reduce)').matches;

  function storedTheme() {
    try {
      const value = localStorage.getItem(STORAGE_KEY);
      return value === 'dark' || value === 'light' ? value : null;
    } catch {
      return null;
    }
  }

  function currentTheme() {
    if (root.dataset.theme === 'dark' || root.dataset.theme === 'light') return root.dataset.theme;
    return storedTheme() || (darkQuery && darkQuery.matches ? 'dark' : 'light');
  }

  function syncToggleButtons(theme) {
    const isDark = theme === 'dark';
    const nextLabel = isDark ? 'Switch to light theme' : 'Switch to dark theme';
    for (const btn of document.querySelectorAll('.theme-toggle')) {
      btn.setAttribute('aria-pressed', String(isDark));
      btn.setAttribute('aria-label', nextLabel);
      btn.setAttribute('title', nextLabel);
    }
  }

  function applyTheme(theme, persist) {
    root.dataset.theme = theme;
    syncToggleButtons(theme);
    if (persist) {
      try {
        localStorage.setItem(STORAGE_KEY, theme);
      } catch {
        // Ignore storage errors in private browsing.
      }
    }
  }

  function toggleTheme() {
    const next = currentTheme() === 'dark' ? 'light' : 'dark';
    const update = () => applyTheme(next, true);
    if (typeof document.startViewTransition === 'function' && !reducedMotion()) {
      document.startViewTransition(update);
    } else {
      update();
    }
  }

  // Initial sync
  applyTheme(currentTheme(), false);

  for (const btn of document.querySelectorAll('.theme-toggle')) {
    btn.addEventListener('click', toggleTheme);
  }

  if (darkQuery && typeof darkQuery.addEventListener === 'function') {
    darkQuery.addEventListener('change', (event) => {
      if (!storedTheme()) {
        applyTheme(event.matches ? 'dark' : 'light', false);
      }
    });
  }

  // Sticky header hairline on scroll
  const header = document.querySelector('.site-header');
  if (header) {
    const syncScroll = () => header.classList.toggle('scrolled', window.scrollY > 8);
    window.addEventListener('scroll', syncScroll, { passive: true });
    syncScroll();
  }

  // Quiet click-to-zoom lightbox
  const dialog = document.getElementById('lightbox');
  const triggers = document.querySelectorAll('[data-zoom-src]');
  if (dialog && typeof dialog.showModal === 'function' && triggers.length) {
    const body = dialog.querySelector('.lightbox-body');
    const caption = dialog.querySelector('.lightbox-caption');
    const closeBtn = dialog.querySelector('.lightbox-close');
    let opener = null;

    function openLightbox(trigger) {
      const src = trigger.dataset.zoomSrc;
      const alt = trigger.dataset.zoomAlt || '';
      const text = trigger.dataset.zoomCaption || alt;
      if (!src || !body) return;

      opener = trigger;
      const img = document.createElement('img');
      img.src = src;
      img.alt = alt;
      body.replaceChildren(img);
      if (caption) caption.textContent = text;
      dialog.showModal();
    }

    for (const trigger of triggers) {
      trigger.addEventListener('click', () => openLightbox(trigger));
    }
    if (closeBtn) {
      closeBtn.addEventListener('click', () => dialog.close());
    }
    dialog.addEventListener('click', (event) => {
      if (event.target === dialog) dialog.close();
    });
    dialog.addEventListener('close', () => {
      if (body) body.replaceChildren();
      if (opener instanceof HTMLElement) opener.focus({ preventScroll: true });
    });
  }
})();
