"""Compare sticker artwork with a Git revision without launching the app.

python scripts/measure-sticker.py <path/to/libresvg-HASH.rlib> <path/to/libonce_cell-HASH.rlib>
Use the project's x86_64-pc-windows-msvc/desktop-release/deps artifacts (resvg 0.47).
Both versions use the checkout's icons, font and motion curve.
"""
import argparse
from pathlib import Path
import subprocess


ROOT = Path(__file__).resolve().parents[1]
SOURCE = "src/gpui_overlay/sticker.rs"
BUILD = ROOT / "target/sticker-bench"


def extract(name, source):
    # Keep include_bytes! relative to the same depth as src/gpui_overlay.
    core = source[source.index("use resvg::usvg;"):source.index("pub(super) fn render")]
    marker = "let options = options(key.text);"
    if core.count(marker) != 1:
        raise ValueError(f"Check {name} artwork build counter before benchmarking")
    core = core.replace(marker, "BUILDS.with(|n| n.set(n.get()+1)); " + marker)
    (BUILD / f"{name}.rs").write_text(core, encoding="utf8")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("resvg", type=Path)
    parser.add_argument("once_cell", type=Path)
    parser.add_argument("--base", default="3391622")
    args = parser.parse_args()
    deps = args.resvg.resolve().parent
    host = deps.parents[2] / deps.parent.name / "deps"
    BUILD.mkdir(parents=True, exist_ok=True)
    extract("before", subprocess.check_output(
        ["git", "show", f"{args.base}:{SOURCE}"], cwd=ROOT, encoding="utf8"))
    extract("after", (ROOT / SOURCE).read_text(encoding="utf8"))
    exe = BUILD / "measure-sticker.exe"
    subprocess.run([
        "rustc", "--edition=2024", "-O", "-L", f"dependency={deps}", "-L", f"dependency={host}",
        "--extern", f"resvg={args.resvg.resolve()}", "--extern", f"once_cell={args.once_cell.resolve()}",
        ROOT / "scripts/measure-sticker.rs", "-o", exe,
    ], check=True)
    subprocess.run([exe], check=True)


if __name__ == "__main__":
    main()
