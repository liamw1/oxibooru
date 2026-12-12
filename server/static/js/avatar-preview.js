(() => {
    document.addEventListener('change', (e) => {
        const input = e.target;
        if (!(input instanceof HTMLInputElement) || !input.matches('#user-edit input[type=file][name=avatar]')) return;

        const file = input.files?.[0];
        if (!file) return;

        const avatar = input.closest('.avatar');
        avatar.querySelector('input[type=radio][value=manual]').checked = true;

        // A data URL is used because the content security policy doesn't allow blob URLs for images
        const reader = new FileReader();
        reader.addEventListener('load', () => {
            const thumbnail = avatar.querySelector('.thumbnail');
            thumbnail.style.backgroundImage = `url("${reader.result}")`;
            thumbnail.querySelector('img').src = reader.result;
        });
        reader.readAsDataURL(file);
    });
})();
