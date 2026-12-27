// Shows an error when a request never got a response, e.g. because the server is down
(() => {
    const showError = (text) => {
        let messages = document.querySelector('#content-holder .messages');
        if (!messages) {
            messages = document.createElement('div');
            messages.className = 'messages';
            document.getElementById('content-holder').prepend(messages);
        }
        const message = document.createElement('div');
        message.className = 'message error';
        message.textContent = text;
        messages.replaceChildren(message);
    };

    document.addEventListener('htmx:error', (event) => {
        const { ctx, error } = event.detail;
        if (!ctx || ctx.response || error?.name === 'AbortError') return;
        showError("Couldn't reach the server.");
    });

    // Browsers can't send folders, and Firefox leaves the request hanging instead of failing
    document.addEventListener('drop', (event) => {
        if (!event.target.matches?.('input[type=file]')) return;
        const hasFolder = [...event.dataTransfer.items].some((item) => item.webkitGetAsEntry()?.isDirectory);
        if (!hasFolder) return;
        event.preventDefault();
        showError("Folders can't be uploaded.");
    });
})();
