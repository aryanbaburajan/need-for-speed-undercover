// PlayBook BARs use the standard single-disk ZIP central directory.
const decoder = new TextDecoder();
const binaryPath = "native/needforspeed09_richmond";
const expectedHash = "9d64dd410a31448d14974f400920fe42f4451de15feb947ebfe5087b67061d7c";

async function view(file, start, size) {
    return new DataView(await file.slice(start, start + size).arrayBuffer());
}

export async function openArchive(file) {
    const tailStart = Math.max(0, file.size - 65557);
    const tail = await view(file, tailStart, file.size - tailStart);
    let pos = tail.byteLength - 22;
    while (pos >= 0 && !(tail.getUint32(pos, true) === 0x06054b50 &&
        pos + 22 + tail.getUint16(pos + 20, true) === tail.byteLength)) pos--;
    if (pos < 0) throw Error("Choose a valid PlayBook BAR file.");
    const count = tail.getUint16(pos + 10, true);
    const directorySize = tail.getUint32(pos + 12, true);
    const directoryOffset = tail.getUint32(pos + 16, true);
    if (directorySize > 8 * 1024 * 1024 || directoryOffset + directorySize > file.size) throw Error("Invalid BAR directory.");
    const directory = await view(file, directoryOffset, directorySize);
    const entries = new Map();
    let total = 0;
    for (let i = 0, offset = 0; i < count; i++) {
        if (directory.getUint32(offset, true) !== 0x02014b50) throw Error("Invalid BAR directory entry.");
        const length = directory.getUint16(offset + 28, true);
        const name = decoder.decode(new Uint8Array(directory.buffer, offset + 46, length));
        const size = directory.getUint32(offset + 24, true);
        total += size;
        if (total > 768 * 1024 * 1024) throw Error("This BAR exceeds the supported release size.");
        entries.set(name, {
            method: directory.getUint16(offset + 10, true), packed: directory.getUint32(offset + 20, true),
            start: directory.getUint32(offset + 42, true), size,
        });
        offset += 46 + length + directory.getUint16(offset + 30, true) + directory.getUint16(offset + 32, true);
    }
    async function read(name, type = "") {
        const entry = entries.get(name);
        if (!entry) throw Error("Missing game file: " + name);
        const header = await view(file, entry.start, 30);
        if (header.getUint32(0, true) !== 0x04034b50) throw Error("Invalid BAR file header.");
        const start = entry.start + 30 + header.getUint16(26, true) + header.getUint16(28, true);
        const packed = file.slice(start, start + entry.packed, type);
        if (entry.method === 0 && packed.size === entry.size) return packed;
        if (entry.method !== 8) throw Error("Unsupported BAR compression.");
        const stream = packed.stream().pipeThrough(new DecompressionStream("deflate-raw"));
        let produced = 0;
        const bounded = stream.pipeThrough(new TransformStream({
            transform(chunk, controller) {
                produced += chunk.byteLength;
                if (produced > entry.size) throw Error("Game file exceeds its declared size: " + name);
                controller.enqueue(chunk);
            },
        }));
        const blob = await new Response(bounded).blob();
        if (blob.size !== entry.size) throw Error("Incomplete game file: " + name);
        return blob.slice(0, blob.size, type);
    }
    return {entries, read};
}

export async function executable(archive) {
    const binary = await (await archive.read(binaryPath)).arrayBuffer();
    const digest = new Uint8Array(await crypto.subtle.digest("SHA-256", binary));
    if (Array.from(digest, byte => byte.toString(16).padStart(2, "0")).join("") !== expectedHash) {
        throw Error("Choose the PlayBook 1.4.11.0 release of Need for Speed Undercover.");
    }
    return binary;
}
