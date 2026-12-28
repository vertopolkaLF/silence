(() => {
    const repo = 'https://api.github.com/repos/vertopolkaLF/silence';
    const stars = document.getElementById('github-stars');
    if (stars) {
        fetch(repo).then(response => response.json()).then(data => {
            if (Number.isInteger(data.stargazers_count)) {
                stars.innerHTML = data.stargazers_count + ' <iconify-icon icon="solar:star-bold" style="font-size: 0.9rem; color: #fde047;"></iconify-icon>';
            }
        }).catch(() => {});
    }

    async function windowsArch() {
        const hints = navigator.userAgentData;
        if (hints?.getHighEntropyValues) {
            const info = await hints.getHighEntropyValues(['architecture', 'bitness', 'wow64']).catch(() => null);
            if (info?.architecture === 'arm') return 'arm64';
            if (info?.architecture === 'x86' && info.bitness === '32' && !info.wow64) return 'x86';
        }
        if (/arm|aarch64/i.test(navigator.userAgent)) return 'arm64';
        if (/Win32|i686|x86_32/i.test(navigator.userAgent) && !/WOW64|Win64|x64/i.test(navigator.userAgent)) return 'x86';
        return 'x64';
    }

    // Keep the ordinary /releases/latest links if GitHub is rate-limited or a package is missing.
    async function setInstallerLinks() {
        const response = await fetch(repo + '/releases/latest');
        if (!response.ok) return;
        const release = await response.json();
        if (release.draft || release.prerelease || !/^v?\d+\.\d+\.\d+$/.test(release.tag_name)) return;
        const version = release.tag_name.replace(/^v/, '');
        if (Number(version.split('.')[0]) >= 3) {
            document.querySelectorAll('[data-latest-version]').forEach(el => {
                el.textContent = 'silence! ' + version;
            });
        }
        const arch = await windowsArch();
        const name = 'silence-' + version + '-windows-' + arch + '-setup.exe';
        const installer = release.assets.find(asset => asset.name === name);
        if (!installer) return;
        document.querySelectorAll('[data-download-link]').forEach(link => {
            link.href = installer.browser_download_url;
        });
    }
    setInstallerLinks().catch(() => {});
})();
