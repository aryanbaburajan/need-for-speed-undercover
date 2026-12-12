"""Build the Vercel static site using only the browser runtime."""
import json
import shutil
from serve import ROOT, runtime_patches

output = ROOT / "dist"
output.mkdir(exist_ok=True)
for name in ("index.html", "main.js", "archive.js", "worker.js", "gles.js", "pcm-worklet.js", "runtime.wasm"):
    shutil.copyfile(ROOT / "web" / name, output / name)
(output / "patches.json").write_text(json.dumps(runtime_patches(True)))
