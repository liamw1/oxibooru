// Configures Ruffle, which reads this when it loads
window.RufflePlayer = {
    config: {
        autoplay: document.currentScript.dataset.autoplay,
        splashScreen: false,
    },
};

// Movies are transparent so that the thumbnail behind them is visible until they start playing
(() => {
    const fillBackground = ({ target }) => {
        if (target.isPlaying && target.metadata) {
            target.style.background = target.metadata.backgroundColor ?? 'white';
        }
    };
    document.addEventListener('loadedmetadata', fillBackground, true);
    document.addEventListener('click', fillBackground);
})();
