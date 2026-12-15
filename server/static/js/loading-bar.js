// Adds a loading bar for slower requests
/* Adapted from NProgress, (c) 2013, 2014 Rico Sta. Cruz - http://ricostacruz.com/nprogress
 * @license MIT */
(() => {
    const DELAY_MS = 150, MINIMUM = 0.08, SPEED = 200, TRICKLE_RATE = 0.02, TRICKLE_SPEED = 200;
    let status = null, pending = 0, timer = null;

    const translate = n => `translate3d(${(n - 1) * 100}%,0,0)`;

    function set(n) {
        const fromStart = status === null;
        n = Math.max(n, MINIMUM);
        status = n === 1 ? null : n;

        let progress = document.getElementById('nprogress');
        if (!progress) {
            progress = document.createElement('div');
            progress.id = 'nprogress';
            progress.innerHTML = '<div class="bar"></div>';
            progress.firstChild.style.transform = translate(fromStart ? 0 : n);
            document.body.append(progress);
        }
        const bar = progress.firstChild;
        progress.offsetWidth; // Forces a reflow so the change below transitions
        bar.style.transition = `all ${SPEED}ms ease`;
        bar.style.transform = translate(n);

        if (n === 1) {
            progress.style.transition = 'none';
            progress.style.opacity = 1;
            progress.offsetWidth;
            setTimeout(() => {
                progress.style.transition = `all ${SPEED}ms linear`;
                progress.style.opacity = 0;
                setTimeout(() => document.getElementById('nprogress')?.remove(), SPEED);
            }, SPEED);
        }
    }

    function start() {
        if (!status) set(0);
        const trickle = () => setTimeout(() => {
            if (!status) return;
            set(Math.min(status + Math.random() * TRICKLE_RATE, 0.994));
            trickle();
        }, TRICKLE_SPEED);
        trickle();
    }

    document.addEventListener('htmx:before:request', () => {
        if (pending++ === 0) timer = setTimeout(() => { timer = null; start(); }, DELAY_MS);
    });
    document.addEventListener('htmx:after:request', () => {
        if (--pending > 0) return;
        if (timer) { clearTimeout(timer); timer = null; }
        else if (status) set(1);
    });
})();
