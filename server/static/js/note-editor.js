// Draws, moves and resizes notes on top of a post. The notes themselves live in the edit form: the server renders
// the overlay from its fields, and every change made here is written back to them.
(() => {
    const ADD_BUTTON = 'button[value=add-note]';
    const NOTE_ITEM = 'li[data-note]';
    const ARROWS = { ArrowLeft: [-1, 0], ArrowUp: [0, -1], ArrowRight: [1, 0], ArrowDown: [0, 1] };

    // Distances in pixels
    const DRAG_DISTANCE = 4;
    const BOX_DISTANCE = 10;
    const SNAP_DISTANCE = 10;
    const MIN_BOX_SIZE = 5;
    // Relative to the size of the post, like the points of a note
    const MIN_SIZE = 0.005;

    let selected = null;
    let gesture = null;
    let draft = null;

    const overlay = () => document.getElementById('post-notes');
    const addButton = () => document.querySelector(ADD_BUTTON);
    const isDrawing = () => overlay()?.dataset.state === 'drawing';

    const clamp = (value, min, max) => Math.max(min, Math.min(value, max));
    const format = (points) => points.map((point) => point.map((value) => +value.toFixed(6)).join(',')).join(' ');

    function position(event) {
        const { left, top, width, height } = overlay().getBoundingClientRect();
        return [clamp((event.clientX - left) / width, 0, 1), clamp((event.clientY - top) / height, 0, 1)];
    }

    function toPixels([x, y]) {
        const { width, height } = overlay().getBoundingClientRect();
        return [x * width, y * height];
    }

    const difference = ([x0, y0], [x1, y1]) => [x1 - x0, y1 - y0];
    const distance = (from, to) => Math.hypot(...toPixels(difference(from, to)));

    function mapAxes(points, transform) {
        const [xs, ys] = [0, 1].map((axis) => transform(points.map((point) => point[axis]), axis));
        return xs.map((x, i) => [x, ys[i]]);
    }

    const translate = (points, delta) => mapAxes(points, (values, axis) => {
        const shift = clamp(delta[axis], -Math.min(...values), 1 - Math.max(...values));
        return values.map((value) => value + shift);
    });

    // Drags the edges nearest to `grabbed`, while the opposite edges stay in place
    const resize = (points, delta, grabbed) => mapAxes(points, (values, axis) => {
        const min = Math.min(...values);
        const max = Math.max(...values);
        const size = max - min;
        if (size === 0) return values;

        const fromStart = grabbed[axis] < (min + max) / 2;
        const anchor = fromStart ? max : min;
        const newSize = clamp(size + (fromStart ? -delta[axis] : delta[axis]), MIN_SIZE, fromStart ? max : 1 - min);
        return values.map((value) => anchor + ((value - anchor) * newSize) / size);
    });

    const moveVertex = (points, delta, index) =>
        points.with(index, points[index].map((value, axis) => clamp(value + delta[axis], 0, 1)));

    const box = ([x0, y0], [x1, y1]) => [[x0, y0], [x1, y0], [x1, y1], [x0, y1]];

    function renderVertices(note, points) {
        const vertices = [...note.querySelectorAll('.vertex')];
        while (vertices.length > points.length) vertices.pop().remove();
        while (vertices.length < points.length) {
            const vertex = document.createElement('div');
            vertex.className = 'vertex';
            vertex.dataset.vertex = vertices.length;
            note.append(vertex);
            vertices.push(vertex);
        }
        vertices.forEach((vertex, i) => {
            vertex.style.left = `${points[i][0] * 100}%`;
            vertex.style.top = `${points[i][1] * 100}%`;
        });
    }

    function render(note, points) {
        note.querySelector('polygon').setAttribute('points', format(points));
        renderVertices(note, points);
        ['--x', '--y'].forEach((property, axis) => {
            const values = points.map((point) => point[axis]);
            note.style.setProperty(property, `${(Math.min(...values) + Math.max(...values)) * 50}%`);
        });
    }

    function select(index) {
        if (selected?.index === index) return;
        if (isDrawing()) setDrawing(false);
        deselect();

        const item = document.querySelector(`li[data-note="${index}"]`);
        const note = overlay()?.querySelector(`.note[data-note="${index}"]`);
        if (!item || !note) return;

        const input = item.querySelector('.polygon');
        const points = input.value.trim().split(/\s+/).map((point) => point.split(',').map(Number));
        selected = { index, item, note, input, points };
        for (const element of [item, note, overlay()]) element.dataset.state = 'selected';
        renderVertices(note, selected.points);
    }

    function deselect() {
        if (!selected) return;
        for (const element of [selected.item, selected.note, overlay()]) delete element?.dataset.state;
        selected.note.querySelectorAll('.vertex').forEach((vertex) => vertex.remove());
        selected = null;
        gesture = null;
    }

    function update(points) {
        selected.points = points;
        selected.input.value = format(points);
        render(selected.note, points);
    }

    function discardDraft() {
        // Also finds a finished shape that never reached the server
        overlay().querySelectorAll('.note:not([data-note])').forEach((note) => note.remove());
        draft = null;
    }

    function setDrawing(enabled) {
        deselect();
        discardDraft();
        if (enabled) {
            overlay().dataset.state = 'drawing';
            overlay().scrollIntoView({ block: 'nearest' });
        } else {
            delete overlay().dataset.state;
        }
    }

    function drawingPosition(event) {
        const point = position(event);
        const { points } = draft;
        if (points.length >= 3 && distance(point, points[0]) < SNAP_DISTANCE) return points[0];
        if (!event.shiftKey) return point;

        const last = points.at(-1);
        const [dx, dy] = toPixels(difference(last, point));
        return Math.abs(dx) > Math.abs(dy) ? [point[0], last[1]] : [last[0], point[1]];
    }

    function startOrExtendDraft(event) {
        if (!draft) {
            overlay().insertAdjacentHTML(
                'beforeend',
                `<div class="note" data-state="drawing">
                    <svg viewBox="0 0 1 1" preserveAspectRatio="none"><polygon vector-effect="non-scaling-stroke"/></svg>
                </div>`,
            );
            draft = { note: overlay().lastElementChild, points: [position(event)], corner: null, pressed: true };
        } else {
            const point = drawingPosition(event);
            if (point === draft.points[0]) return finishDraft(draft.points);
            draft.points.push(point);
        }
        render(draft.note, draft.points);
    }

    function previewDraft(event) {
        const { note, points, pressed } = draft;
        if (pressed && points.length === 1 && distance(points[0], position(event)) >= BOX_DISTANCE) {
            draft.corner = position(event);
        }
        if (draft.corner) {
            draft.corner = position(event);
            render(note, box(points[0], draft.corner));
        } else {
            const next = drawingPosition(event);
            const isClosing = next === points[0];
            note.classList.toggle('closing', isClosing);
            render(note, isClosing ? points : [...points, next]);
        }
    }

    function releaseDraft() {
        draft.pressed = false;
        if (!draft.corner) return;

        const [start] = draft.points;
        const isTooSmall = toPixels(difference(start, draft.corner)).some((size) => Math.abs(size) < MIN_BOX_SIZE);
        if (isTooSmall) discardDraft();
        else finishDraft(box(start, draft.corner));
    }

    // The server adds the note to the form, just like a new tag. The shape stays visible until the response replaces it.
    function finishDraft(points) {
        render(draft.note, points);
        draft = null;
        delete overlay().dataset.state;

        const button = addButton();
        button.form.elements['new-note'].value = format(points);
        button.form.requestSubmit(button);
    }

    function startGesture(event, transform) {
        gesture = { start: position(event), points: selected.points, transform, active: false };
        overlay().setPointerCapture(event.pointerId);
    }

    document.addEventListener('pointerdown', (event) => {
        if (event.button !== 0 || !event.isPrimary || !addButton() || !overlay()) return;
        if (!event.target.closest?.('.post-content')) return;
        if (isDrawing()) {
            overlay().setPointerCapture(event.pointerId);
            startOrExtendDraft(event);
            return;
        }

        const note = event.target.closest('.note');
        if (note?.dataset.note) select(note.dataset.note);
        if (!selected) return;

        const { vertex } = event.target.dataset;
        if (event.shiftKey) {
            const grabbed = position(event);
            startGesture(event, (points, delta) => resize(points, delta, grabbed));
        } else if (vertex) {
            startGesture(event, (points, delta) => moveVertex(points, delta, Number(vertex)));
        } else if (note) {
            startGesture(event, translate);
        } else {
            deselect();
        }
    });

    document.addEventListener('pointermove', (event) => {
        if (!event.isPrimary) return;
        if (draft) {
            previewDraft(event);
        } else if (gesture) {
            const current = position(event);
            gesture.active ||= distance(gesture.start, current) >= DRAG_DISTANCE;
            if (gesture.active) update(gesture.transform(gesture.points, difference(gesture.start, current)));
        }
    });

    for (const type of ['pointerup', 'pointercancel']) {
        document.addEventListener(type, (event) => {
            if (!event.isPrimary) return;
            if (draft?.pressed) type === 'pointerup' ? releaseDraft() : discardDraft();
            gesture = null;
        });
    }

    document.addEventListener('dblclick', (event) => {
        if (selected && event.target.closest?.('#post-notes')) selected.item.querySelector('textarea').focus();
    });

    function handleDrawingKey(event) {
        if (event.key === 'Enter') {
            if (draft?.points.length >= 3) finishDraft(draft.points);
        } else if (event.key === 'Escape') {
            if (!draft) setDrawing(false);
            else if (draft.corner || draft.points.length === 1) discardDraft();
            else render(draft.note, draft.points = draft.points.slice(0, -1));
        } else {
            return event.key === 'Delete' || event.key in ARROWS;
        }
        return true;
    }

    function handleSelectionKey(event) {
        if (event.key === 'Escape') {
            if (gesture) update(gesture.points);
            else deselect();
            gesture = null;
        } else if (event.key === 'Delete') {
            selected.item.querySelector('button.remove').click();
        } else if (event.key === 'Enter' && event.target === document.body) {
            selected.item.querySelector('textarea').focus();
        } else if (event.key in ARROWS && !event.altKey && !event.metaKey) {
            const { width, height } = overlay().getBoundingClientRect();
            const step = event.ctrlKey ? 10 : 1;
            const [x, y] = ARROWS[event.key];
            const delta = [(x * step) / width, (y * step) / height];
            update(event.shiftKey ? resize(selected.points, delta, [1, 1]) : translate(selected.points, delta));
        } else {
            return false;
        }
        return true;
    }

    // Capturing, so that keys used here don't reach keyboard shortcuts
    document.addEventListener(
        'keydown',
        (event) => {
            if (event.isComposing || event.target.matches?.('input, textarea, select')) return;
            if (isDrawing() ? handleDrawingKey(event) : selected && handleSelectionKey(event)) {
                event.preventDefault();
                event.stopPropagation();
            }
        },
        true,
    );

    document.addEventListener('focusin', (event) => {
        const item = event.target.closest?.(NOTE_ITEM);
        if (item) select(item.dataset.note);
        else deselect();
    });

    // Markdown is only rendered by the server, so edited text is shown as is until the next response
    document.addEventListener('input', (event) => {
        const item = event.target.closest?.(NOTE_ITEM);
        const text = overlay()?.querySelector(`.note[data-note="${item?.dataset.note}"] .wrapper`);
        if (!text) return;
        text.classList.add('plain');
        text.textContent = event.target.value;
    });

    document.addEventListener('click', (event) => {
        if (!event.target.closest?.(ADD_BUTTON) || !overlay()) return;
        event.preventDefault();
        setDrawing(!isDrawing());
    });

    document.addEventListener('htmx:after:swap', () => {
        if (draft && !draft.note.isConnected) draft = null;
        if (selected && !(selected.note.isConnected && selected.item.isConnected)) deselect();
        const item = document.activeElement?.closest(NOTE_ITEM);
        if (item) select(item.dataset.note);
    });
})();
