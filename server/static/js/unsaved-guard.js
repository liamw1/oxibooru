// Asks for confirmation before leaving a page with unsaved changes in a form[data-unsaved-guard].
// A form counts as changed if the server rendered it with data-dirty (changes kept across a
// round trip, like an added tag) or if its fields differ from how they were rendered.
(() => {
    const FORM = 'form[data-unsaved-guard]';
    const MESSAGE = 'You have unsaved changes. Are you sure you want to leave?';

    const snapshots = new WeakMap();
    // Forms the user agreed to leave, or that sent a request of their own (which may end in an HX-Redirect)
    const released = new WeakSet();

    const serialize = (form) =>
        JSON.stringify([...new FormData(form)].map(([name, value]) => [name, value.name ?? value]));

    const snapshotNewForms = () => {
        for (const form of document.querySelectorAll(FORM)) {
            if (!snapshots.has(form)) snapshots.set(form, serialize(form));
        }
    };
    document.addEventListener('DOMContentLoaded', snapshotNewForms);
    document.addEventListener('htmx:after:swap', snapshotNewForms);

    const isDirty = (form) =>
        !released.has(form)
        && (form.hasAttribute('data-dirty') || (snapshots.has(form) && serialize(form) !== snapshots.get(form)));

    const guardedForms = () => [...document.querySelectorAll(FORM)];

    const confirmLeave = (forms) => {
        const dirty = forms.filter(isDirty);
        if (dirty.length && !window.confirm(MESSAGE)) return false;
        dirty.forEach((form) => released.add(form));
        return true;
    };

    window.addEventListener('beforeunload', (e) => {
        if (guardedForms().some(isDirty)) e.preventDefault();
    });

    document.addEventListener('htmx:before:request', (e) => {
        const { request, target } = e.detail.ctx;
        if (request.form?.matches(FORM)) {
            // Swapping only part of the form leaves the rest of its changes unsaved
            const isPartial = target !== request.form && request.form.contains(target);
            if (!isPartial) released.add(request.form);
            return;
        }
        if (!confirmLeave(guardedForms().filter((form) => target?.contains(form)))) e.preventDefault();
    });

    window.navigation?.addEventListener('navigate', (e) => {
        if (e.navigationType === 'traverse' && e.cancelable && !confirmLeave(guardedForms())) e.preventDefault();
    });
})();
