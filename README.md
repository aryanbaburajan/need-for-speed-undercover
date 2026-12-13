# NFS Undercover PlayBook browser runtime

This project runs the 1.4.11.0 BlackBerry PlayBook executable from a player-selected BAR in a WebAssembly ARMv7 emulator. The emulator adapts the QNX app's native calls to a browser worker and translates its OpenGL ES 1 rendering to WebGL 2. The original BAR supplies the executable and all game data.

## Run on your home network

Put your NFS Undercover PlayBook 1.4.11.0 BAR in the project folder. From that folder, run:

```sh
python3 tools/serve.py --lan --unlocked --port 8082
```

Open the printed LAN URL on a device connected to the same network and click **Start Need for Speed Undercover**. The server supplies the archive and bundled WebAssembly runtime. The browser downloads the BAR at startup (about 305 MB), runs the game locally, and keeps its own saves. This mode needs Python 3.9+ on the host. Use `--bar "/path/to/game.bar"` to select a particular archive. Press Ctrl+C in the server terminal to stop sharing it.

## Run locally

1. With Python 3.9 or later and Rust installed, run:

   ```sh
   rustup target add wasm32-unknown-unknown
   python3 tools/serve.py
   ```

2. Open [the local runtime](http://127.0.0.1:8080/) in a desktop browser with WebGL 2 and OffscreenCanvas support. Choose your own PlayBook 1.4.11.0 BAR file, then click **Start Need for Speed Undercover** and wait for the game's loading screen. Startup can take over a minute on slower machines.

Use the backtick key to toggle the runtime log or add `?stats` to the URL to display runtime counters.

Click or tap the game display for the original touch controls. Arrow Left and Arrow Right, or A and D, simulate PlayBook tilt. Hold S to brake and Space while steering to flick briefly in the opposite direction before tilting hard into the turn. Press N for nitro or Esc to pause or resume. IndexedDB keeps the game's save data in the local browser profile. Use the same browser profile and server address, including port, to restore your career, confirmed car selection, purchased upgrades, and settings. Reloading starts the game from its save.

Chrome testing reached the opening driving tutorial and advanced from its briefing to the in-game car view using the original touch button. Later races and progression still need verification. The browser reads the archive locally and remembers it in IndexedDB when storage is available. You can choose a different file from the launcher.

The QNX compatibility layer is specific to this BAR release. Music and cutscene playback depend on support for the packaged codecs. The original PCM sound effects play through Web Audio. Some fixed-function rendering features are incomplete.

## Reference

The ARM interpreter, ELF loader, guest libc, and software texture decoders are adapted from Aryan Baburajan's [Modern Combat 2 browser runtime](https://github.com/aryanbaburajan/modern-combat-2/tree/096714007fd04f8b0a139bd515f7f99131eba8f9). By default the local server listens on loopback and serves the runtime and patch definitions. The game executable, icon, and assets come from the file selected in the browser.

## Unlocked mode

Run `python3 tools/serve.py --unlocked --port 8081` and open
[the unlocked runtime](http://127.0.0.1:8081/). This applies the patches to the
player’s executable in browser memory. It bypasses the startup tutorial, opens the
career and Quick Race selection gates, fills the career garage with 18 playable cars in game order,
filters hatchbacks, traffic cars, and placeholders from the car selectors,
and sets career cash to 99,999,999 when starting or loading a career. Existing
eligible cars and their upgrades are retained when loading a save. Confirming a car or an upgrade saves it before the garage menu changes.
Using port 8081 gives the modified run a separate browser save from port 8080.

## Production deployment

Vercel runs `python3 tools/build_site.py` to assemble the unlocked launcher in
`dist/`. The build copies an explicit list of browser files. When changing
the Rust runtime, rebuild the wasm32 release as described above and copy
`engine/target/wasm32-unknown-unknown/release/nfs_runtime.wasm` to
`web/runtime.wasm` before committing.
