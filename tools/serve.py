#!/usr/bin/env python3
"""Build and serve the local browser runtime."""
import argparse
import json
import shutil
import subprocess
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import urlsplit
from unlocked import unlocked_patches

ROOT = Path(__file__).resolve().parents[1]
WASM = ROOT / "engine/target/wasm32-unknown-unknown/release/nfs_runtime.wasm"
ASSETS = {
    "/": (ROOT / "web/index.html", "text/html; charset=utf-8"),
    "/main.js": (ROOT / "web/main.js", "text/javascript; charset=utf-8"),
    "/archive.js": (ROOT / "web/archive.js", "text/javascript; charset=utf-8"),
    "/worker.js": (ROOT / "web/worker.js", "text/javascript; charset=utf-8"),
    "/gles.js": (ROOT / "web/gles.js", "text/javascript; charset=utf-8"),
    "/pcm-worklet.js": (ROOT / "web/pcm-worklet.js", "text/javascript; charset=utf-8"),
    "/runtime.wasm": (WASM, "application/wasm"),
}


def runtime_patches(unlocked):
    patches = unlocked_patches() if unlocked else []
    patches.append((0x106990, list(b"md_title_duration::%lli\0")))
    return patches


def handler_for(unlocked):
    config = json.dumps(runtime_patches(unlocked)).encode()

    class Handler(BaseHTTPRequestHandler):
        def respond(self, data, media_type="application/octet-stream"):
            self.send_response(200)
            self.send_header("Content-Type", media_type)
            self.send_header("Content-Length", str(len(data)))
            self.send_header("X-Content-Type-Options", "nosniff")
            self.send_header("Cache-Control", "no-cache")
            self.end_headers()
            self.wfile.write(data)

        def log_request(self, code="-", size="-"):
            if str(code) != "200":
                super().log_request(code, size)

        def do_GET(self):
            request = urlsplit(self.path)
            if request.path in ASSETS:
                path, content_type = ASSETS[request.path]
                self.respond(path.read_bytes(), content_type)
            elif request.path == "/patches.json":
                self.respond(config, "application/json")
            else:
                self.send_error(404)

    return Handler


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--port", type=int, default=8080)
    parser.add_argument("--skip-build", action="store_true", help="Serve the existing WebAssembly build")
    parser.add_argument("--unlocked", action="store_true", help="Skip the tutorial, unlock events and cars, and start with maximum cash")
    args = parser.parse_args()
    if not args.skip_build:
        cargo = shutil.which("cargo") or str(Path.home() / ".cargo/bin/cargo")
        subprocess.run(
            [cargo, "build", "--locked", "--release", "--lib", "--target", "wasm32-unknown-unknown"],
            cwd=ROOT / "engine",
            check=True,
        )
    if not WASM.is_file():
        parser.exit(1, "WebAssembly build missing. Run again without --skip-build.\n")

    with ThreadingHTTPServer(("127.0.0.1", args.port), handler_for(args.unlocked)) as server:
        print(f"Open http://127.0.0.1:{server.server_port}/", flush=True)
        try:
            server.serve_forever()
        except KeyboardInterrupt:
            pass


if __name__ == "__main__":
    main()
