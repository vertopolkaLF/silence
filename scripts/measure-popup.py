"""Compare volume popup refresh code against a Git revision without running the app.

Run python scripts/measure-popup.py [base-revision] on Windows with rustc.
Lookup includes copying known keys (done on the UI thread in the app). UI
measures cache eviction and row reconciliation. Excludes polling, GPUI, image
loading and rendering. Both versions use the working tree's data types.
"""
from pathlib import Path
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
POPUP = "src/gpui_overlay/volume_popup.rs"


def between(text, start, end):
    a = text.index(start) + len(start)
    return text[a:text.index(end, a)]


def methods(vol, label):
    refresh = between(vol, "fn refresh_apps(", "fn set_apps(")
    snapshot = between(refresh, "let known", "cx.spawn")
    fallback = refresh.index("snapshot.unwrap_or_else")
    lookup = between(refresh[fallback:], "});", ".map(|path|")
    retain = between(vol, "self.applied_apps_refresh = refresh;", "for (path, png) in icons")
    rows = between(vol, "let live_before = self.live_apps();", "if self.live_apps() != live_before")
    return f"""
impl View {{
    fn lookup_{label}(&self, apps: &[AppVolume]) -> Vec<PathBuf> {{
        let known{snapshot}
        {lookup}.collect::<Vec<_>>();
        icons
    }}

    fn ui_{label}(&mut self, apps: Vec<AppVolume>, icons: Vec<PathBuf>, animate: bool,
                  image: &Arc<Image>, now: Instant) -> (bool, bool) {{
        {retain}
        for path in icons {{ self.icons.insert(path, Some(image.clone())); }}
        let live_before = self.live_apps();
        {rows}
        (changed, self.live_apps() != live_before)
    }}
}}
"""


base = sys.argv[1] if len(sys.argv) > 1 else "3391622"
before = subprocess.check_output(["git", "show", f"{base}:{POPUP}"], cwd=ROOT, encoding="utf8")
after = (ROOT / POPUP).read_text(encoding="utf8")
sessions = (ROOT / "src/volume_sessions.rs").read_text(encoding="utf8")
motion = (ROOT / "src/gpui_overlay/motion.rs").read_text(encoding="utf8")
code = f"""
mod motion {{ {motion} }}
#[derive(Clone, Debug, PartialEq)]
pub struct AppVolume {between(sessions, "pub struct AppVolume ", "struct Session")}
#[derive(Clone, PartialEq)]
enum Target {between(after, "enum Target ", "impl Target")}
struct AppRow {between(after, "struct AppRow ", "/// A drag starts")}
{methods(before, "before")}
{methods(after, "after")}
"""
with tempfile.TemporaryDirectory() as folder:
    path = Path(folder) / "popup.rs"
    harness = Path(__file__).with_suffix(".rs").read_text(encoding="utf8")
    path.write_text(harness + code, encoding="utf8")
    exe = path.with_suffix(".exe")
    subprocess.run(["rustc", "--edition=2024", "-O", path, "-o", exe], check=True, cwd=folder)
    subprocess.run([exe], check=True)
