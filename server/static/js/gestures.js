(() => {
    const THRESHOLD = 100;

    let initialX = null;
    let initialY = null;

    function reset() {
        initialX = null;
        initialY = null;
    }

    function onTouchStart(e) {
        // propagate up, outside elements won't catch post
        const element = e.target.closest?.("[data-swipe]");

        if (!element) reset();
        else {
            initialX = e.touches[0].clientX;
            initialY = e.touches[0].clientY;
        }
    }

    function onTouchEnd(e) {
        if (initialX === null) return;

        const clientX = e.changedTouches?.[0].clientX;
        const clientY = e.changedTouches?.[0].clientY;

        const direction = initialX > clientX; // true = ltr
        const diffX = Math.abs(clientX - initialX);
        const diffY = Math.abs(clientY - initialY);

        // big enough X swipe + small enough Y swipe
        if (diffX >= THRESHOLD && diffX > diffY) {
            open(direction ? '.next-post' : '.previous-post');
        }

    }

    function open(selector) {
        const link = document.querySelector(`${selector} a.view-mode`);
        if (link?.checkVisibility()) link.click();
    }

    window.addEventListener("touchstart", onTouchStart);
    window.addEventListener("touchend", onTouchEnd);
})();
