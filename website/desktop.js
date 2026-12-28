(() => {
    const desktop = document.getElementById('volume');
    const apps = desktop.querySelectorAll('.task-app');
    const icon = desktop.querySelector('.osd-app');
    const label = desktop.querySelector('.osd-title b');
    const amount = desktop.querySelector('.osd-title span');
    const reduced = matchMedia('(prefers-reduced-motion: reduce)');
    let current = desktop.querySelector('.is-selected');

    function display(app, level) {
        const value = Math.max(0, Math.min(100, level));
        if (current !== app) {
            current.classList.remove('is-selected');
            current = app;
            current.classList.add('is-selected');
            icon.replaceChildren(app.querySelector('svg').cloneNode(true));
            label.textContent = app.dataset.name;
            desktop.style.setProperty('--app', getComputedStyle(app).getPropertyValue('--accent'));
            if (!reduced.matches) icon.animate([
                { opacity: 0, transform: 'translateY(5px) scale(.85)' },
                { opacity: 1, transform: 'none' },
            ], { duration: 180 });
        }
        app.setAttribute('aria-valuenow', String(value));
        amount.textContent = value + '%';
        desktop.style.setProperty('--level', value + '%');
        desktop.classList.add('used');
    }

    for (const app of apps) {
        const getLevel = () => Number(app.getAttribute('aria-valuenow'));
        app.addEventListener('wheel', event => {
            if (event.ctrlKey || event.metaKey || !event.deltaY) return;
            const value = getLevel();
            if (event.deltaY > 0 ? value === 0 : value === 100) return;
            event.preventDefault();
            display(app, value - Math.sign(event.deltaY) * 4);
        }, { passive: false });

        app.addEventListener('keydown', event => {
            const value = getLevel();
            const levels = {
                Home: 0, End: 100, PageDown: value - 10, PageUp: value + 10,
                ArrowLeft: value - 4, ArrowDown: value - 4,
                ArrowRight: value + 4, ArrowUp: value + 4,
            };
            if (!Object.hasOwn(levels, event.key)) return;
            event.preventDefault();
            display(app, levels[event.key]);
        });

        let start;
        app.addEventListener('focus', () => display(app, getLevel()));
        app.addEventListener('click', () => display(app, getLevel()));
        app.addEventListener('pointerdown', event => {
            if (!event.isPrimary || event.button !== 0) return;
            app.setPointerCapture(event.pointerId);
            start = { y: event.clientY, value: getLevel() };
            display(app, start.value);
        });
        app.addEventListener('pointermove', event => {
            if (!start || !app.hasPointerCapture(event.pointerId)) return;
            display(app, start.value + Math.round((start.y - event.clientY) / 2));
        });
        app.addEventListener('lostpointercapture', () => { start = null; });
    }
})();
