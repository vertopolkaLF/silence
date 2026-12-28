(() => {
    // Keep names and color availability aligned with src/gpui_overlay/theme.rs.
    const themes = [
        ['silence', 'silence!'], ['opal', 'Opal'], ['windows', 'Windows'],
        ['material', 'Material You'], ['cute', 'Cute'], ['sticker', 'Cute Sticker'],
        ['neon', 'Neon'], ['brutal', 'Brutalism'], ['terminal', 'Terminal'],
        ['blueprint', 'Blueprint'], ['cassette', 'Cassette'], ['paper', 'Paper'],
        ['radar', 'Radar'], ['silk', 'Silk'], ['studio', 'Studio 76'],
        ['punch', 'Punch'], ['orbit', 'Orbit'], ['epaper', 'E-Paper'],
        ['airline', 'Airline'], ['sprint', 'Sprint'], ['mixtape', 'Mixtape']
    ];
    const fixedPalette = new Set(['cute', 'sticker', 'cassette', 'silk', 'studio', 'punch', 'epaper']);
    const tracks = [
        ['Afterglow', 'Luna Park', 'afterglow'],
        ['Orbital', 'Echo Vale', 'orbital'],
        ['Wild Bloom', 'June Atlas', 'bloom']
    ];
    const $ = selector => document.querySelector(selector);
    const icon = name => '<svg aria-hidden="true"><use href="#demo-' + name + '"/></svg>';
    const initial = () => ({ theme: 'neon', font: '', colors: {} });
    const styles = { mic: initial(), volume: initial() };
    const outputs = [{ level: 64, muted: false }, { level: 36, muted: false }];
    const range = $('#demo-level');
    const previewRange = $('#preview-level');
    const grid = $('.ov-grid');
    const picker = $('#lab-color');
    const font = $('#lab-font');
    const mic = $('#lab-mic');
    let target = 'both';
    let live = $('#desk-key').getAttribute('aria-pressed') !== 'true';
    let output = 0;
    let track = 0;

    const selected = () => target === 'both' ? [styles.mic, styles.volume] : [styles[target]];
    const level = () => outputs[output].muted ? 0 : outputs[output].level;
    const color = style => style.colors[style.theme];
    const state = (button, on) => button.setAttribute('aria-pressed', String(on));

    function song() {
        const [title, artist, cover] = tracks[track];
        return '<div class="song"><img src="covers/' + cover + '.svg" alt="" width="50" height="50">' +
            '<span><b>' + title + '</b><small>' + artist + '</small></span></div>';
    }

    function soundLevel() {
        return '<div class="meter-row"><span class="meter-speaker"></span>' +
            '<span class="meter"><i></i></span><b class="level"></b></div>';
    }

    function draw(container, style, mode) {
        const isMic = mode === 'mic';
        const isTrack = mode === 'track' || mode === 'combined';
        const isVolume = mode === 'volume' || mode === 'combined';
        const current = style.theme;
        const panel = document.createElement('div');
        panel.className = 'osd skin-' + current + ' osd-' + mode;
        if (style.font) panel.style.setProperty('--type', style.font + ', sans-serif');
        if (color(style)) {
            panel.style.setProperty('--picked', color(style));
            if (isMic) panel.style.setProperty('--mute', color(style));
        }
        if (isMic) {
            panel.classList.toggle('muted', !live);
            const short = current === 'sprint' || current === 'mixtape';
            panel.innerHTML = '<span class="micon">' + icon(live ? 'mic' : 'off') + '</span>' +
                (short ? (live ? 'Live' : 'Muted') : '<span>Mic<span class="mic-prefix">rophone</span> ' + (live ? 'on' : 'muted') + '</span>');
        }
        if (isTrack) panel.insertAdjacentHTML('beforeend', song());
        if (isVolume) panel.insertAdjacentHTML('beforeend', soundLevel());
        container.replaceChildren(panel);
        return panel;
    }

    function showMic() {
        draw(mic, styles.mic, 'mic');
        state(mic, !live);
    }

    function showLevel() {
        const value = level();
        const speaker = icon(value ? 'volume' : 'quiet');
        range.value = previewRange.value = value;
        range.style.setProperty('--level', value + '%');
        $('.volume-control output').textContent = value + '%';
        const mute = $('#demo-mute-output');
        mute.innerHTML = speaker;
        state(mute, !value);
        mute.setAttribute('aria-label', value ? 'Mute demo output' : 'Unmute demo output');
        document.querySelectorAll('.lab-stage .meter-row').forEach(row => {
            row.querySelector('.meter-speaker').innerHTML = speaker;
            row.querySelector('.level').textContent = value;
            row.closest('.osd').style.setProperty('--level', value + '%');
            row.closest('.osd').classList.toggle('muted', !value);
        });
    }

    function showMusic() {
        $('#demo-track').innerHTML = song();
        draw($('#lab-track'), styles.volume, 'track');
        draw($('#lab-combined'), styles.volume, 'combined');
        showLevel();
    }

    function update() {
        showMic();
        draw($('#lab-volume'), styles.volume, 'volume');
        showMusic();
        const chosen = selected();
        const primary = chosen[0];
        const editable = chosen.find(item => !fixedPalette.has(item.theme));
        const sameTheme = chosen.every(item => item.theme === primary.theme);
        grid.querySelectorAll('button').forEach(button => {
            state(button, sameTheme && button.dataset.theme === primary.theme);
        });
        document.querySelectorAll('[data-target]').forEach(button => state(button, button.dataset.target === target));
        font.value = chosen.every(item => item.font === primary.font) ? primary.font : '';
        $('#swatches').hidden = !editable;
        $('.custom-color').hidden = !editable;
        $('#fixed-ink').hidden = Boolean(editable);
        if (editable) {
            const preview = editable === styles.mic ? $('#lab-mic .osd') : $('#lab-volume .osd');
            picker.value = color(editable) || getComputedStyle(preview).getPropertyValue('--accent').trim();
            $('#swatches').querySelectorAll('button').forEach(b => state(b, b.dataset.color === picker.value));
        }
        const name = item => themes.find(([id]) => id === item.theme)[1];
        $('#lab-summary').textContent = 'Mic · ' + name(styles.mic) + '     Volume · ' + name(styles.volume);
    }

    function setAccent(value) {
        selected().forEach(style => {
            if (!fixedPalette.has(style.theme)) style.colors[style.theme] = value;
        });
        update();
    }

    function chooseTheme(id) {
        selected().forEach(style => { style.theme = id; });
        update();
        if (!matchMedia('(prefers-reduced-motion: reduce)').matches) {
            document.querySelectorAll('.lab-stage .osd').forEach(panel => {
                panel.animate([{ opacity: 0.35, translate: '0 5px' }, { opacity: 1, translate: '0 0' }], { duration: 190 });
            });
        }
    }

    for (const [id, name] of themes) {
        const button = document.createElement('button');
        button.type = 'button';
        button.className = 'ov-cell';
        button.dataset.theme = id;
        button.innerHTML = '<span class="mini osd skin-' + id + '" aria-hidden="true">' +
            '<span class="micon">' + icon('mic') + '</span><span class="meter"><i></i></span></span>' +
            '<span class="ov-name">' + name + '</span>';
        button.addEventListener('click', () => chooseTheme(id));
        grid.append(button);
    }

    const palette = { Cyan: '#19f0ff', Mint: '#71e6b1', Lime: '#c4ff49', Peach: '#ff935a', Pink: '#ff5297', Lilac: '#c39aff' };
    for (const [name, hex] of Object.entries(palette)) {
        const button = document.createElement('button');
        button.type = 'button';
        button.dataset.color = hex;
        button.setAttribute('aria-label', name);
        button.style.setProperty('--swatch', hex);
        button.addEventListener('click', () => setAccent(hex));
        $('#swatches').append(button);
    }
    document.querySelectorAll('[data-target]').forEach(button => {
        button.addEventListener('click', () => { target = button.dataset.target; update(); });
    });
    picker.addEventListener('input', () => setAccent(picker.value));
    font.addEventListener('change', () => {
        selected().forEach(style => { style.font = font.value; });
        update();
    });
    $('#lab-reset').addEventListener('click', () => {
        styles.mic = initial();
        styles.volume = initial();
        target = 'both';
        update();
    });
    document.addEventListener('mic-preview', event => { live = event.detail; showMic(); });
    mic.addEventListener('click', () => $('#desk-key').click());

    document.querySelectorAll('[data-skip]').forEach(button => button.addEventListener('click', () => {
        const direction = Number(button.dataset.skip);
        track = (track + direction + tracks.length) % tracks.length;
        showMusic();
        if (!matchMedia('(prefers-reduced-motion: reduce)').matches) {
            document.querySelectorAll('.song').forEach(song => {
                song.animate([{ opacity: 0, transform: 'translateX(' + 18 * direction + 'px)' },
                    { opacity: 1, transform: 'none' }], { duration: 240, easing: 'ease-out' });
            });
        }
    }));

    const devices = document.querySelectorAll('.outputs button');
    devices.forEach((button, index) => button.addEventListener('click', () => {
        output = index;
        devices.forEach((device, i) => state(device, i === output));
        showLevel();
    }));
    function changeLevel(value) {
        const device = outputs[output];
        device.muted = !value;
        if (value) device.level = value;
        showLevel();
    }
    $('#demo-mute-output').addEventListener('click', () => {
        outputs[output].muted = !outputs[output].muted;
        showLevel();
    });
    for (const slider of [range, previewRange]) {
        slider.addEventListener('input', () => changeLevel(Number(slider.value)));
        slider.parentElement.addEventListener('wheel', adjustWheel, { passive: false });
    }
    function adjustWheel(event) {
        if (event.ctrlKey || event.metaKey || !event.deltaY) return;
        const next = Math.min(100, Math.max(0, level() - Math.sign(event.deltaY) * 4));
        if (next === level()) return;
        event.preventDefault();
        changeLevel(next);
    }
    update();
})();
