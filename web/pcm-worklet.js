class PcmMixer extends AudioWorkletProcessor {
    constructor() {
        super();
        this.streams = new Map();
        this.port.onmessage = ({data}) => {
            for (const {stream, rate, channels, gain, samples} of data) {
                if (!samples.byteLength) {
                    this.streams.delete(stream);
                    continue;
                }
                const pcm = new Int16Array(samples);
                const frames = Math.floor(pcm.length / channels);
                if (!frames) continue;
                let queue = this.streams.get(stream);
                if (!queue) {
                    queue = {packets: [], end: 0};
                    this.streams.set(stream, queue);
                }
                const start = queue.end > currentFrame ? queue.end : currentFrame + sampleRate * 0.018;
                const step = rate / sampleRate;
                queue.end = start + frames / step;
                queue.packets.push({pcm, channels, gain: gain / 32768, start, end: queue.end, frames, step});
            }
        };
    }

    process(_inputs, [output]) {
        const [left, right] = output;
        const end = currentFrame + left.length;
        for (const [stream, queue] of this.streams) {
            for (const packet of queue.packets) {
                if (packet.start >= end) break;
                if (!packet.gain) continue;
                const first = Math.max(currentFrame, Math.ceil(packet.start));
                const last = Math.min(end, Math.ceil(packet.end));
                const {channels, pcm, gain, frames, step} = packet;
                for (let frame = first; frame < last; frame++) {
                    const position = (frame - packet.start) * step;
                    const sample = Math.floor(position);
                    const frac = position - sample;
                    const index = sample * channels;
                    const next = Math.min(sample + 1, frames - 1) * channels;
                    const out = frame - currentFrame;
                    const l = pcm[index] + frac * (pcm[next] - pcm[index]);
                    left[out] += l * gain;
                    if (channels === 1) {
                        right[out] += l * gain;
                    } else {
                        const r = pcm[index + 1] + frac * (pcm[next + 1] - pcm[index + 1]);
                        right[out] += r * gain;
                    }
                }
            }
            while (queue.packets.length && queue.packets[0].end <= end) queue.packets.shift();
            if (!queue.packets.length) this.streams.delete(stream);
        }
        return true;
    }
}

registerProcessor("nfs-pcm", PcmMixer);
