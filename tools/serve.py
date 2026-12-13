#!/usr/bin/env python3
"""Build and serve the local browser runtime."""
import argparse
import json
import shutil
import socket
import subprocess
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import urlsplit
from zipfile import ZipFile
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


def handler_for(unlocked, wasm=WASM, bar=None):
    assets = {**ASSETS, "/runtime.wasm": (wasm, "application/wasm")}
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
            if bar and request.path == "/local/game.bar":
                with bar.open("rb") as stream:
                    self.send_response(200)
                    self.send_header("Content-Type", "application/octet-stream")
                    self.send_header("Content-Length", str(bar.stat().st_size))
                    self.end_headers()
                    try:
                        shutil.copyfileobj(stream, self.wfile, 256 * 1024)
                    except (BrokenPipeError, ConnectionResetError):
                        pass
            elif bar and request.path == "/local/icon.png":
                with ZipFile(bar) as archive:
                    self.respond(archive.read("native/icon.png"), "image/png")
            elif bar and request.path == "/":
                page = assets["/"][0].read_text().replace(
                    "<head>", '<head><meta name="game-package" content="/local/game.bar">'
                ).replace('href="data:,"', 'href="/local/icon.png"')
                self.respond(page.encode(), assets["/"][1])
            elif request.path in assets:
                path, content_type = assets[request.path]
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
    parser.add_argument("--lan", action="store_true", help="Serve the local BAR to browsers on your network using the bundled runtime")
    parser.add_argument("--bar", type=Path, help="BAR for LAN mode (defaults to the sole .bar in the project folder)")
    args = parser.parse_args()
    bar = None
    if args.lan:
        packages = [args.bar] if args.bar else list(ROOT.glob("*.bar"))
        if len(packages) != 1 or not packages[0].is_file():
            parser.error("Select your PlayBook BAR with --lan --bar /path/to/game.bar")
        bar = packages[0]
    elif args.bar:
        parser.error("--bar requires --lan")
    wasm = ROOT / "web/runtime.wasm" if args.lan else WASM
    if not args.skip_build and not args.lan:
        cargo = shutil.which("cargo") or str(Path.home() / ".cargo/bin/cargo")
        subprocess.run(
            [cargo, "build", "--locked", "--release", "--lib", "--target", "wasm32-unknown-unknown"],
            cwd=ROOT / "engine",
            check=True,
        )
    if not wasm.is_file():
        parser.exit(1, "WebAssembly build missing. Run again without --skip-build.\n")

    bind = "0.0.0.0" if args.lan else "127.0.0.1"
    with ThreadingHTTPServer((bind, args.port), handler_for(args.unlocked, wasm, bar)) as server:
        print(f"Open http://127.0.0.1:{server.server_port}/", flush=True)
        if args.lan:
            try:
                # Ask the kernel which interface it would use. UDP connect sends no data.
                with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as sock:
                    sock.connect(("192.0.2.1", 9))
                    address = sock.getsockname()[0]
            except OSError:
                address = "<computer-LAN-IP>"
            print(f"On another device open http://{address}:{server.server_port}/", flush=True)
        try:
            server.serve_forever()
        except KeyboardInterrupt:
            pass


if __name__ == "__main__":
    main()
