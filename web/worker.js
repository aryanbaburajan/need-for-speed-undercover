import {openArchive, executable} from "./archive.js";
import {Gles} from "./gles.js";

const decoder = new TextDecoder();
const saves = new Map();
const resources = new Map();
const fileReader = new FileReaderSync();
let pcmPackets = [];
let pendingLogs = [];
let engine;
let database;
let failed = false;
const notify = (type, details = {}) => postMessage({type, ...details});
const wasm = () => engine.memory.buffer;
const text = (ptr, size) => decoder.decode(new Uint8Array(wasm(), ptr, size));

function useSaves() {
    return new Promise((resolve, reject) => {
        const request = indexedDB.open("nfs-playbook-saves", 1);
        request.onupgradeneeded = () => request.result.createObjectStore("files");
        request.onerror = () => reject(request.error);
        request.onsuccess = () => {
            database = request.result;
            const cursor = database.transaction("files").objectStore("files").openCursor();
            cursor.onerror = () => reject(cursor.error);
            cursor.onsuccess = () => {
                if (!cursor.result) return resolve();
                saves.set(cursor.result.key, cursor.result.value);
                cursor.result.continue();
            };
        };
    });
}

function persist(path, bytes) {
    if (!database) return;
    const transaction = database.transaction("files", "readwrite");
    const files = transaction.objectStore("files");
    if (bytes) files.put(bytes, path);
    else files.delete(path);
    transaction.onerror = () => notify("log", {message: "Could not save " + path});
}

async function fetchLocal(path) {
    const response = await fetch(path);
    if (!response.ok) throw new Error(`Could not load ${path} (HTTP ${response.status}).`);
    return response;
}

async function loadAssets(archive) {
    const metadata = Object.create(null);
    for (const [name, entry] of archive.entries) {
        if (!name.startsWith("native/res/") || name.endsWith("/")) continue;
        const path = name.slice(7);
        metadata[path] = entry.size;
        const mediaType = /\.m4v$/i.test(path) ? "video/mp4" : /\.mp3$/i.test(path) ? "audio/mpeg" : "";
        const blob = await archive.read(name, mediaType);
        resources.set(path, mediaType ? blob : new Uint8Array(await blob.arrayBuffer()));
    }
    return metadata;
}

function readFile(path, offset, size) {
    const asset = resources.get(path);
    if (asset instanceof Blob) return new Uint8Array(fileReader.readAsArrayBuffer(asset.slice(offset, offset + size)));
    return asset?.subarray(offset, offset + size) ?? new Uint8Array();
}

async function start(display, file, serverPackage) {
    const graphics = new Gles(display, notify);
    const graphicsNames = new Map();
    let presented = false;
    const archive = await openArchive(file ?? await (await fetchLocal(serverPackage)).blob());
    const [binary, patches, runtime, metadata] = await Promise.all([
        executable(archive),
        fetchLocal("/patches.json").then(response => response.json()),
        fetchLocal("/runtime.wasm"),
        loadAssets(archive),
        useSaves().catch(error => notify("log", {message: `Save storage unavailable: ${error}`})),
    ]);
    for (const [offset, bytes] of patches) new Uint8Array(binary).set(bytes, offset);
    const {instance} = await WebAssembly.instantiateStreaming(runtime, {env: {
        host_log: (ptr, size) => {
            const message = text(ptr, size);
            if (message.startsWith("thread ") || message.startsWith("not an ELF") || message.startsWith("missing main")) {
                failed = true;
                notify("fault", {message});
            } else {
                pendingLogs.push(message);
            }
        },
        host_now: () => performance.now(),
        host_wall: () => Date.now() / 1000,
        host_file_size: (ptr, size) => {
            const key = text(ptr, size);
            return Object.hasOwn(metadata, key) ? metadata[key] : -1;
        },
        host_file_read: (ptr, size, offset, dst, length) => {
            const bytes = readFile(text(ptr, size), offset, length);
            new Uint8Array(wasm(), dst, length).set(bytes);
            return bytes.length;
        },
        host_save_size: (ptr, size) => saves.get(text(ptr, size))?.length ?? -1,
        host_save_read: (ptr, size, dst) => {
            const data = saves.get(text(ptr, size));
            if (data) new Uint8Array(wasm(), dst, data.length).set(data);
        },
        host_save_store: (ptr, size, data, length) => {
            const path = text(ptr, size);
            const bytes = new Uint8Array(wasm(), data, length).slice();
            saves.set(path, bytes);
            persist(path, bytes);
        },
        host_save_delete: (ptr, size) => {
            const path = text(ptr, size);
            saves.delete(path);
            persist(path);
        },
        host_pcm: (stream, rate, channels, gain, ptr, size) => {
            const samples = new Uint8Array(wasm(), ptr, size).slice().buffer;
            pcmPackets.push({stream, rate, channels, gain, samples});
        },
        host_media: (ptr, size, context, value, length) =>
            notify("media", {event: text(ptr, size), context, value: text(value, length),
                blob: text(ptr, size) === "play" ? resources.get(text(value, length)) : undefined}),
        host_graphics: (ptr, size, args, base) => {
            // The runtime passes immutable thunk names or static string literals.
            let name = graphicsNames.get(ptr);
            if (name === undefined) {
                name = text(ptr, size);
                graphicsNames.set(ptr, name);
            }
            const memory = wasm();
            if (name === "eglSwapBuffers") presented = true;
            return graphics.call(name, new Uint32Array(memory, args, 9), memory, base) ?? 0;
        },
    }});
    engine = instance.exports;
    const buffer = engine.nfs_binary_buffer(binary.byteLength);
    new Uint8Array(wasm(), buffer, binary.byteLength).set(new Uint8Array(binary));
    if (engine.nfs_start() < 0) {
        if (!failed) notify("fault", {message: "The executable could not be loaded. See the runtime log."});
        return;
    }

    let lastUpdate = 0;
    const scheduler = new MessageChannel();
    scheduler.port1.onmessage = tick;
    function tick() {
        try {
            if (presented && !graphics.readyForFrame()) {
                setTimeout(tick, 4);
                return;
            }
            presented = false;
            const before = engine.nfs_instructions();
            let result = 1;
            const deadline = performance.now() + 8;
            do {
                result = engine.nfs_step(65_536);
            } while (!(presented && graphics.limitFrameQueue) &&
                result > 0 && engine.nfs_instructions() !== before && performance.now() < deadline);
            if (presented) graphics.setRacePacing(Boolean(engine.nfs_race_active()));
            if (pcmPackets.length) {
                postMessage({type: "pcm", packets: pcmPackets}, pcmPackets.map((packet) => packet.samples));
                pcmPackets = [];
            }
            if (pendingLogs.length) {
                notify("log", {message: pendingLogs.join("\n")});
                pendingLogs = [];
            }
            if (result <= 0) {
                if (result === 0) notify("exit");
                if (result < 0 && !failed) notify("fault", {message: "The guest stopped. See the runtime log."});
                return;
            }
            const now = performance.now();
            if (now - lastUpdate >= 250) {
                notify("progress", {instructions: engine.nfs_instructions(), frames: engine.nfs_frames()});
                lastUpdate = now;
            }
            if (before === engine.nfs_instructions()) setTimeout(tick, 4);
            else scheduler.port2.postMessage(null);
        } catch (error) {
            notify("fault", {message: error.stack || String(error)});
        }
    }
    tick();
}

onmessage = ({data}) => {
    if (data.type === "start") {
        start(data.display, data.file, data.serverPackage).catch((error) => notify("fault", {message: error.stack || String(error)}));
    } else if (data.type === "touch" && engine?.nfs_touch) {
        engine.nfs_touch(data.phase, data.id, data.x, data.y);
    } else if (data.type === "media-finished") {
        engine?.nfs_media_finished(data.context);
    } else if (data.type === "race-shortcut") {
        engine?.nfs_race_shortcut(data.pause);
    } else if (data.type === "driving-input") {
        engine?.nfs_driving_input(data.direction, data.heavyTilt, data.brake);
    }
};
