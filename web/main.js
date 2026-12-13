import {openArchive} from "./archive.js";

const run = document.querySelector("#run");
const status = document.querySelector("#status");
const log = document.querySelector("#log");
const setup = document.querySelector("#setup-layer");
const files = document.querySelector("#files");
const stats = document.querySelector("#stats");
const picker = document.querySelector("#bar");
const params = new URLSearchParams(location.search);
log.hidden = !params.has("log");
let selectedFile;
let iconUrl;
window.addEventListener("keydown", (event) => {
    if (event.code === "Backquote" && !event.repeat) log.hidden = !log.hidden;
});
// Store the original package separately from career saves.
const cache = new Promise((resolve, reject) => {
    const request = indexedDB.open("nfs-playbook-package", 1);
    request.onupgradeneeded = () => request.result.createObjectStore("package");
    request.onsuccess = () => resolve(request.result);
    request.onerror = () => reject(request.error);
}).catch(() => null);

async function selectFile(file, remember) {
    picker.disabled = true;
    run.disabled = true;
    selectedFile = undefined;
    files.textContent = "Checking game files…";
    try {
        const archive = await openArchive(file);
        const icon = await archive.read("native/icon.png", "image/png");
        if (iconUrl) URL.revokeObjectURL(iconUrl);
        document.querySelector('link[rel="icon"]').href = iconUrl = URL.createObjectURL(icon);
        selectedFile = file;
        files.textContent = file.name + " ready.";
        if (remember) {
            const db = await cache;
            if (db) await new Promise((resolve, reject) => {
                const tx = db.transaction("package", "readwrite");
                tx.objectStore("package").put(file, "bar");
                tx.oncomplete = resolve;
                tx.onabort = () => reject(tx.error);
            });
        }
    } catch (error) {
        files.textContent = selectedFile ? "Ready for this session. Browser storage is unavailable." :
            "Could not load this BAR. " + error.message;
        picker.value = "";
    } finally {
        picker.disabled = false;
        run.disabled = !selectedFile;
    }
}
picker.onchange = () => {
    if (picker.files[0]) selectFile(picker.files[0], true);
};
const serverPackage = document.querySelector('meta[name="game-package"]')?.content;
if (serverPackage) {
    picker.hidden = true;
    document.querySelector('label[for="bar"]').hidden = true;
    files.textContent = "Game files supplied by the local server.";
    run.disabled = false;
} else {
    picker.disabled = true;
    cache.then(db => {
        if (!db) { picker.disabled = false; return; }
        const request = db.transaction("package").objectStore("package").get("bar");
        request.onsuccess = () => {
            if (request.result) selectFile(request.result, false);
            else picker.disabled = false;
        };
        request.onerror = () => { picker.disabled = false; };
    });
}
const displayContainer = document.querySelector("#display");
const media = new Map();
let canvas = document.querySelector("#screen");
let worker;
let effects;
let mixer;
const pcmStreams = new Map();

function stop(message, showLog = false) {
    worker?.terminate();
    effects?.close().catch(() => {});
    effects = undefined;
    mixer = undefined;
    pcmStreams.clear();
    for (const [context] of media) stopMedia(context);
    worker = undefined;
    held.clear();
    setup.hidden = false;
    status.hidden = stats.hidden = true;
    files.textContent = message;
    run.textContent = "Restart Need for Speed Undercover";
    if (showLog) log.hidden = false;
    run.focus();
}

run.addEventListener("click", () => {
    if (worker) return;
    if (!selectedFile && !serverPackage) return;

    const screen = canvas.cloneNode();
    canvas.replaceWith(screen);
    canvas = screen;
    if (!canvas.transferControlToOffscreen) {
        files.textContent = "This browser needs OffscreenCanvas support.";
        return;
    }

    if (window.AudioContext) {
        const context = effects = new AudioContext();
        context.resume().catch(() => {});
        context.audioWorklet?.addModule("/pcm-worklet.js").then(() => {
            if (effects !== context) return;
            mixer = new AudioWorkletNode(context, "nfs-pcm", {numberOfInputs: 0, outputChannelCount: [2]});
            mixer.connect(context.destination);
        }).catch(() => {});
    }
    log.textContent = "";
    setup.hidden = true;
    status.hidden = false;
    stats.textContent = "";
    stats.hidden = !params.has("stats");
    status.textContent = "Loading the PlayBook executable…";

    try {
        worker = new Worker("/worker.js", {type: "module"});
    } catch (error) {
        stop(error.message || "The runtime worker could not start.", true);
        return;
    }
    worker.onmessage = ({data}) => {
        const {type, message, frames, instructions} = data;
        if (type === "log" || type === "fault") {
            log.textContent = (log.textContent + message + "\n").slice(-16_000);
        }
        if (type === "pcm") {
            if (mixer) mixer.port.postMessage(data.packets, data.packets.map(({samples}) => samples));
            else for (const packet of data.packets) playPcm(packet);
        } else if (type === "media") {
            mediaEvent(data);
        } else if (type === "fault") {
            stop(message.split("\n", 1)[0], true);
        } else if (type === "progress") {
            if (frames > 0) status.hidden = true;
            if (!stats.hidden) stats.textContent = `${instructions.toLocaleString()} ARM instructions · ${frames.toLocaleString()} frames`;
        } else if (type === "exit") {
            stop("The game process exited.");
        }
    };
    worker.onerror = ({message}) => stop(message || "The runtime worker failed.", true);
    const display = canvas.transferControlToOffscreen();
    worker.postMessage({type: "start", display, file: selectedFile, serverPackage}, [display]);
});

for (const [eventName, phase] of [["pointerdown", 0], ["pointermove", 1], ["pointerup", 2], ["pointercancel", 2]]) {
    document.addEventListener(eventName, (event) => {
        if (!worker || event.target !== canvas || (phase === 1 && !event.buttons)) return;
        if (phase === 0) canvas.setPointerCapture(event.pointerId);
        const bounds = canvas.getBoundingClientRect();
        worker.postMessage({
            type: "touch", phase, id: event.pointerId,
            x: Math.round((event.clientX - bounds.left) * canvas.width / bounds.width),
            y: Math.round((event.clientY - bounds.top) * canvas.height / bounds.height),
        });
    });
}


function playPcm({stream, rate, channels, gain, samples}) {
    if (!effects || effects.state !== "running") return;
    let queue = pcmStreams.get(stream);
    if (samples.byteLength === 0) {
        if (queue) for (const source of queue.sources) source.stop();
        pcmStreams.delete(stream);
        return;
    }

    const frames = Math.floor(samples.byteLength / (channels * 2));
    if (!frames) return;
    queue ??= {end: 0, sources: new Set()};
    const now = effects.currentTime;
    pcmStreams.set(stream, queue);
    const audio = effects.createBuffer(channels, frames, 22050);
    const pcm = new DataView(samples);
    for (let channel = 0; channel < channels; channel++) {
        const output = audio.getChannelData(channel);
        for (let frame = 0; frame < frames; frame++) {
            output[frame] = pcm.getInt16((frame * channels + channel) * 2, true) * gain / 32768;
        }
    }

    const source = effects.createBufferSource();
    source.buffer = audio;
    source.playbackRate.value = rate / audio.sampleRate;
    source.connect(effects.destination);
    queue.sources.add(source);
    source.onended = () => {
        source.disconnect();
        queue.sources.delete(source);
        if (queue.sources.size === 0 && pcmStreams.get(stream) === queue) pcmStreams.delete(stream);
    };
    const start = queue.end > now ? queue.end : now + 0.018;
    source.start(start);
    queue.end = start + frames / rate;
}

function stopMedia(context) {
    const existing = media.get(context);
    if (!existing) return;
    media.delete(context);
    URL.revokeObjectURL(existing.src);
    existing.pause();
    existing.removeAttribute("src");
    existing.load();
    existing.remove();
}

function mediaEvent({event, context, value, blob}) {
    if (event === "stop") {
        stopMedia(context);
        return;
    }
    if (event === "seek") {
        const element = media.get(context);
        const seconds = Number(value) / 1000;
        if (element && Number.isFinite(seconds) && seconds >= 0) element.currentTime = seconds;
        return;
    }
    if (event !== "play") return;
    stopMedia(context);
    const video = /\.m4v$/i.test(value);
    const element = document.createElement(video ? "video" : "audio");
    media.set(context, element);
    const finish = () => {
        if (media.get(context) !== element) return;
        stopMedia(context);
        worker?.postMessage({type: "media-finished", context});
    };
    element.onended = finish;
    element.onerror = finish;
    element.playsInline = true;
    if (!blob) return finish();
    element.src = URL.createObjectURL(blob instanceof Blob ? blob : new Blob([blob]));
    if (video) displayContainer.append(element);
    element.play().catch((error) => {
        if (media.get(context) === element) {
            log.textContent += `Could not play ${value}: ${error.message}\n`;
        }
        finish();
    });
}

const left = new Set(["ArrowLeft", "KeyA"]);
const right = new Set(["ArrowRight", "KeyD"]);
const held = new Set();

function updateDrivingInput() {
    const direction = Number([...right].some((key) => held.has(key))) -
        Number([...left].some((key) => held.has(key)));
    worker?.postMessage({
        type: "driving-input", direction, heavyTilt: held.has("Space"), brake: held.has("KeyS"),
    });
}

for (const eventName of ["keydown", "keyup"]) {
    window.addEventListener(eventName, (event) => {
        const {code} = event;
        if (worker && (code === "KeyN" || code === "Escape")) {
            event.preventDefault();
            if (eventName === "keydown" && !event.repeat) {
                worker.postMessage({type: "race-shortcut", pause: code === "Escape"});
            }
            return;
        }
        if (!worker || (!left.has(code) && !right.has(code) && code !== "Space" && code !== "KeyS")) return;
        event.preventDefault();
        if (event.repeat) return;
        if (eventName === "keydown") held.add(code);
        else held.delete(code);
        updateDrivingInput();
    });
}
window.addEventListener("blur", () => {
    held.clear();
    updateDrivingInput();
});
