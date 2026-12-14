"""Build the static site with Python 3.11+ and the workspace version."""
from pathlib import Path
import math
import random
import shutil
import tomllib

site = Path(__file__).resolve().parent
repo = site.parent
out = repo / "target/site"
version = tomllib.loads((repo / "Cargo.toml").read_text())["workspace"]["package"]["version"]
if out.exists():
    shutil.rmtree(out)
shutil.copytree(site / "public", out)
shutil.copyfile(repo / "docs/assets/demo.gif", out / "demo.gif")
shutil.copyfile(repo / "docs/assets/screenshot-project-tasks.png", out / "still.png")
index = (site / "index.html").read_text().replace("{{version}}", version)
(out / "index.html").write_text(index)

# A fixed star field and a ribbon of contour lines around the terminal.
rng = random.Random(12)
svg = ['''<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1600 800" fill="none">
<defs><linearGradient id="wave" x1="0" x2="1" y1="0" y2="0">
<stop stop-color="#2877fe" stop-opacity="0"/><stop offset=".31" stop-color="#26cded" stop-opacity=".48"/>
<stop offset=".64" stop-color="#416afa" stop-opacity=".72"/><stop offset="1" stop-color="#b288ff"/>
</linearGradient></defs>''']
for i in range(160):
    x, y = rng.randrange(1600), rng.randrange(780)
    if i % 17:
        svg.append(f'<circle cx="{x}" cy="{y}" r="{rng.choice([0.6,1,1.3])}" fill="#b3dafa" opacity="{rng.randrange(2,7)/10}"/>')
    else:
        svg.append(f'<path transform="translate({x} {y})" d="M0 -6Q0 0 5 0Q0 0 0 6Q0 0 -5 0Q0 0 0 -6" fill="#b6f0ff"/>')
for i in range(46):
    t = i / 45
    y = int(95 * math.sin(t * math.pi))
    svg.append(f'<path stroke="url(#wave)" stroke-width=".85" opacity="{.62-t*.4:.2f}" d="M280 {680+i*3} C650 {690-i*12} 725 {265+i*12} 1070 {510+y+i*3} S1440 {150+i*9} 1670 {115+i*10}"/>')
(out / "sky.svg").write_text("\n".join(svg + ["</svg>"]))
print(f"Built zdeck {version} in {out}")
