// Supports endless scroll pages: keeps the view still when a previous page is inserted above it,
// and keeps the URL on whichever page is in the middle of the viewport
(() => {
    // Keyed by the request context because HTMX retargets the swap to the new trigger,
    // so the old trigger never receives htmx:after:swap
    const anchors = new WeakMap();

    document.addEventListener('htmx:before:swap', event => {
        const trigger = event.target;
        if (!trigger.matches?.('.pager .load-previous')) {
            return;
        }
        const anchor = trigger.nextElementSibling;
        anchors.set(event.detail.ctx, { anchor, top: anchor.getBoundingClientRect().top });
    });

    document.addEventListener('htmx:after:swap', event => {
        const saved = anchors.get(event.detail?.ctx);
        if (saved) {
            window.scrollBy(0, saved.anchor.getBoundingClientRect().top - saved.top);
        }
    });

    let scheduled = false;
    document.addEventListener('scroll', () => {
        if (scheduled) {
            return;
        }
        scheduled = true;
        requestAnimationFrame(() => {
            scheduled = false;
            const page = document.elementFromPoint(innerWidth / 2, innerHeight / 2)?.closest('.pager .page[data-url]');
            if (!page) {
                return;
            }
            const url = new URL(page.dataset.url, document.baseURI);
            if (url.href !== location.href) {
                // Keeps HTMX's history state so back navigation still restores through HTMX
                history.replaceState(history.state, '', url);
            }
        });
    }, { passive: true });
})();
