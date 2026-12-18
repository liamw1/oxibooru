// Keyboard shortcuts: elements opt in with data-shortcut, a space-separated list of keys such as
// "d ArrowRight" or "Mod+s" (Ctrl or Cmd). Inputs and elements with data-shortcut-focus are focused,
// everything else is clicked.
(() => {
    const TEXT_INPUT = 'input:not([type=checkbox], [type=radio], [type=button], [type=submit]), textarea, select, [contenteditable]';

    function matches(shortcut, event) {
        const modifier = shortcut.startsWith('Mod+');
        const key = modifier ? shortcut.slice(4) : shortcut;
        if (modifier !== (event.ctrlKey || event.metaKey) || event.altKey) {
            return false;
        }
        return event.key === key;
    }

    function isActive(element) {
        return !element.disabled
            && !element.matches('a:not([href]), .inactive, .disabled')
            && getComputedStyle(element).display !== 'none';
    }

    document.addEventListener('keydown', event => {
        // Read on every keypress, since saving settings swaps this meta without reloading the page
        const enabled = document.getElementById('keyboard-shortcuts-state')?.content === 'on';
        if (!enabled || event.defaultPrevented || event.isComposing) {
            return;
        }
        const typing = event.target instanceof Element && event.target.matches(TEXT_INPUT);

        for (const element of document.querySelectorAll('[data-shortcut]')) {
            const shortcuts = element.dataset.shortcut.split(' ');
            const shortcut = shortcuts.find(shortcut => matches(shortcut, event));
            // Shortcuts with a modifier still apply while typing, so Mod+s can save from a text field
            if (!shortcut || (typing && !shortcut.startsWith('Mod+')) || !isActive(element)) {
                continue;
            }

            event.preventDefault();
            if (element.matches(TEXT_INPUT)) {
                element.focus();
                element.setSelectionRange?.(element.value.length, element.value.length);
            } else if ('shortcutFocus' in element.dataset) {
                element.focus();
                // focus() doesn't scroll when the element is already focused
                element.scrollIntoView({ block: 'nearest' });
            } else {
                element.click();
            }
            return;
        }
    });
})();
