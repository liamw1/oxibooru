// Suggestions for inputs with data-autocomplete, the URL of a server-rendered suggestion list.
// With data-autocomplete-mode="query", the server completes the search term under the cursor instead of the whole value.
// With data-autocomplete-submit, picking a suggestion submits the form as if Enter was pressed.
(() => {
    const INPUT = 'input[data-autocomplete]';
    const OPTION = '[role=option]:not([hidden])';
    const DELAY = 250;
    const VERTICAL_SHIFT = 2;

    const container = document.createElement('div');
    container.className = 'autocomplete';

    let input = null;
    let active = -1;
    let timeout = null;
    let controller = null;

    const isQuery = () => input.dataset.autocompleteMode === 'query';
    const isVisible = () => container.style.display === 'block';
    const options = () => [...container.querySelectorAll(OPTION)];

    function hide() {
        clearTimeout(timeout);
        controller?.abort();
        container.style.display = '';
        select(-1);
        input.setAttribute('aria-expanded', 'false');
    }

    // Called when the text or cursor changes, which makes the current suggestions stale
    function schedule() {
        hide();
        timeout = setTimeout(update, DELAY);
    }

    async function update() {
        const { value, selectionStart } = input;
        if (!value.trim()) return;

        controller?.abort();
        controller = new AbortController();
        const url = new URL(input.dataset.autocomplete, document.baseURI);
        url.searchParams.set('before', value.slice(0, selectionStart));
        url.searchParams.set('after', value.slice(selectionStart));
        url.searchParams.set('mode', isQuery() ? 'query' : 'name');
        let response;
        try {
            response = await fetch(url, { signal: controller.signal });
            if (!response.ok) return;
            response = await response.text();
        } catch {
            return;
        }
        show(response);
    }

    function show(response) {
        container.innerHTML = response;
        if (!container.isConnected) document.body.append(container);
        container.style.display = 'block';
        position();
        if (options().length === 0) return hide();
        input.setAttribute('aria-expanded', 'true');
        select(-1);
    }

    // Opens toward the side of the input with more room and drops suggestions that don't fit
    function position() {
        const rect = input.getBoundingClientRect();
        const below = rect.top + rect.height / 2 < window.innerHeight / 2;
        const room = below ? window.innerHeight - rect.bottom : rect.top;

        const visible = options();
        while (visible.length && container.offsetHeight > room) visible.pop().hidden = true;

        const top = below ? rect.bottom - VERTICAL_SHIFT : rect.top - container.offsetHeight + VERTICAL_SHIFT;
        container.style.left = `${rect.left + window.scrollX}px`;
        container.style.top = `${top + window.scrollY}px`;
    }

    function select(index) {
        const all = options();
        active = index >= 0 && index < all.length ? index : -1;
        all.forEach((option, i) => {
            option.classList.toggle('active', i === active);
            option.setAttribute('aria-selected', i === active);
        });
        if (active >= 0) input.setAttribute('aria-activedescendant', all[active].id);
        else input.removeAttribute('aria-activedescendant');
    }

    function step(delta) {
        const count = options().length;
        if (delta > 0) select(active === count - 1 ? -1 : active + 1);
        else select(active === -1 ? count - 1 : active - 1);
    }

    function pick(option) {
        const { head, tail } = option.dataset;
        input.value = head + tail;
        input.setSelectionRange(head.length, head.length);
        hide();
        input.dispatchEvent(new Event('input', { bubbles: true }));
        if ('autocompleteSubmit' in input.dataset) {
            input.form.requestSubmit([...input.form.elements].find((element) => element.type === 'submit'));
        }
    }

    document.addEventListener('focusin', (event) => {
        if (!event.target.matches?.(INPUT)) return;
        input = event.target;
        input.autocomplete = 'off';
        input.setAttribute('role', 'combobox');
        input.setAttribute('aria-autocomplete', 'list');
        input.setAttribute('aria-controls', 'autocomplete-list');
        input.setAttribute('aria-expanded', 'false');
    });

    document.addEventListener('focusout', (event) => {
        if (event.target === input) hide();
    });

    document.addEventListener('input', (event) => {
        if (event.isTrusted && event.target === input) schedule();
    });

    document.addEventListener('click', (event) => {
        if (event.target === input && isQuery()) schedule();
    });

    // Capturing, so that keys used here don't reach keyboard shortcuts or submit the form
    document.addEventListener(
        'keydown',
        (event) => {
            if (event.target !== input || event.isComposing) return;

            if (isQuery() && ['ArrowLeft', 'ArrowRight', 'Home', 'End'].includes(event.key)) schedule();

            if (!isVisible()) {
                if (event.key === 'ArrowDown') update();
                return;
            }
            if (event.key === 'ArrowDown' || (event.key === 'Tab' && !event.shiftKey)) {
                step(1);
            } else if (event.key === 'ArrowUp' || (event.key === 'Tab' && event.shiftKey)) {
                step(-1);
            } else if (event.key === 'Enter' && active >= 0) {
                pick(options()[active]);
            } else if (event.key === 'Escape') {
                hide();
            } else {
                if (event.key === 'Enter') hide();
                return;
            }
            event.preventDefault();
            event.stopPropagation();
        },
        true,
    );

    container.addEventListener('mousedown', (event) => {
        event.preventDefault();
        const option = event.target.closest(OPTION);
        if (option) pick(option);
    });

    container.addEventListener('mouseover', (event) => {
        const option = event.target.closest(OPTION);
        if (option) select(options().indexOf(option));
    });

    document.addEventListener('htmx:after:swap', () => {
        if (input && !input.isConnected) hide();
    });

    window.addEventListener('resize', () => {
        if (isVisible()) hide();
    });
})();
