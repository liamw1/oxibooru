// Shows an error when a request never got a response, e.g. because the server is down
(() => {
    const MESSAGE = "Couldn't reach the server.";

    document.addEventListener('htmx:error', (event) => {
        const { ctx, error } = event.detail;
        if (!ctx || ctx.response || error?.name === 'AbortError') return;

        let messages = document.querySelector('#content-holder .messages');
        if (!messages) {
            messages = document.createElement('div');
            messages.className = 'messages';
            document.getElementById('content-holder').prepend(messages);
        }
        const message = document.createElement('div');
        message.className = 'message error';
        message.textContent = MESSAGE;
        messages.replaceChildren(message);
    });
})();
