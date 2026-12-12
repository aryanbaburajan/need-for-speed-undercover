// OpenGL ES 1 client arrays and matrix state over WebGL 2.
const MODELVIEW = 0x1700;
const PROJECTION = 0x1701;
const TEXTURE = 0x1702;
const FIXED = 0x140c;
const TEXTURE_2D = 0x0de1;
const TEXTURE0 = 0x84c0;
const ALPHA_TEST = 0x0bc0;
const FOG = 0x0b60;
const arrays = [0x8074, 0x8076, 0x8078, 0x8079];
const defaultAttribute = [0, 0, 0, 1];
const componentSize = new Map([
    [0x1400, 1], [0x1401, 1], [0x1402, 2], [0x1403, 2], [0x1406, 4], [FIXED, 4],
]);
const identity = () => [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1];
const bitWord = new Uint32Array(1);
const floatWord = new Float32Array(bitWord.buffer);
function f32(word) {
    bitWord[0] = word;
    return floatWord[0];
}
const fixed = (word) => (word | 0) / 65536;

function multiply(left, right) {
    const output = new Float32Array(16);
    for (let column = 0; column < 4; column++) {
        for (let row = 0; row < 4; row++) {
            for (let term = 0; term < 4; term++) {
                output[column * 4 + row] += left[term * 4 + row] * right[column * 4 + term];
            }
        }
    }
    return output;
}

function makeProgram(gl) {
    const vertex = `#version 300 es
    layout(location=0) in vec4 position;
    layout(location=1) in vec4 color;
    layout(location=2) in vec4 texcoord0;
    layout(location=3) in vec4 texcoord1;
    uniform mat4 modelview, projection, textureMatrix0, textureMatrix1;
    out vec4 tint;
    out vec2 uv0, uv1;
    out float eyeDepth;
    void main() {
        vec4 eye = modelview * position;
        gl_Position = projection * eye;
        tint = color;
        uv0 = (textureMatrix0 * texcoord0).xy;
        uv1 = (textureMatrix1 * texcoord1).xy;
        eyeDepth = abs(eye.z);
    }`;
    const fragment = `#version 300 es
    precision mediump float;
    in vec4 tint;
    in vec2 uv0, uv1;
    in float eyeDepth;
    uniform sampler2D image0, image1;
    uniform int env0, env1, alphaFunc, fogMode;
    uniform float alphaRef, fogStart, fogEnd, fogDensity;
    uniform vec4 fogColor;
    out vec4 result;
    vec4 combine(vec4 primary, vec4 texel, int mode) {
        if (mode == 7681) return texel;
        if (mode == 8449) return vec4(mix(primary.rgb, texel.rgb, texel.a), primary.a);
        if (mode == 260) return vec4(primary.rgb + texel.rgb, primary.a * texel.a);
        return primary * texel;
    }
    void main() {
        vec4 color = tint;
        if (env0 != 0) color = combine(color, texture(image0, uv0), env0);
        if (env1 != 0) color = combine(color, texture(image1, uv1), env1);
        float a = color.a;
        float r = alphaRef;
        if (alphaFunc == 512 ||
            (alphaFunc == 513 && a >= r) || (alphaFunc == 514 && a != r) ||
            (alphaFunc == 515 && a > r) || (alphaFunc == 516 && a <= r) ||
            (alphaFunc == 517 && a == r) || (alphaFunc == 518 && a < r)) discard;
        if (fogMode != 0) {
            float d = fogDensity * eyeDepth;
            float fog = fogMode == 9729 ? (fogEnd - eyeDepth) / max(fogEnd - fogStart, 0.0001) :
                exp(fogMode == 2049 ? -d * d : -d);
            color.rgb = mix(fogColor.rgb, color.rgb, clamp(fog, 0.0, 1.0));
        }
        result = color;
    }`;
    const program = gl.createProgram();
    for (const [kind, source] of [[gl.VERTEX_SHADER, vertex], [gl.FRAGMENT_SHADER, fragment]]) {
        const shader = gl.createShader(kind);
        gl.shaderSource(shader, source);
        gl.compileShader(shader);
        if (!gl.getShaderParameter(shader, gl.COMPILE_STATUS)) {
            throw new Error(gl.getShaderInfoLog(shader));
        }
        gl.attachShader(program, shader);
        gl.deleteShader(shader);
    }
    gl.linkProgram(program);
    if (!gl.getProgramParameter(program, gl.LINK_STATUS)) {
        throw new Error(gl.getProgramInfoLog(program));
    }
    return program;
}

function readComponent(view, address, type, normalize) {
    switch (type) {
        case 0x1400: return normalize ? Math.max(-1, view.getInt8(address) / 127) : view.getInt8(address);
        case 0x1401: return view.getUint8(address) / (normalize ? 255 : 1);
        case 0x1402: return normalize ? Math.max(-1, view.getInt16(address, true) / 32767) : view.getInt16(address, true);
        case 0x1403: return view.getUint16(address, true) / (normalize ? 65535 : 1);
        case 0x1406: return view.getFloat32(address, true);
        case FIXED: return view.getInt32(address, true) / 65536;
        default: throw new Error(`Unsupported GL array format 0x${type.toString(16)}`);
    }
}

const direct = new Set([
    "glBlendFunc", "glClear", "glColorMask", "glCullFace", "glDepthMask", "glFrontFace",
    "glScissor", "glViewport",
]);
const directLength = {glBlendFunc: 2, glClear: 1, glColorMask: 4, glCullFace: 1,
    glDepthMask: 1, glFrontFace: 1, glScissor: 4, glViewport: 4};

export class Gles {
    constructor(canvas, notify) {
        const gl = canvas.getContext("webgl2", {alpha: false, antialias: false, preserveDrawingBuffer: true});
        if (!gl) throw new Error("WebGL 2 could not be initialized.");
        this.gl = gl;
        this.frameFences = [];
        this.limitFrameQueue = false;
        this.width = gl.drawingBufferWidth;
        this.height = gl.drawingBufferHeight;
        // Keep guest drawing offscreen until it explicitly presents a frame.
        this.backbuffer = gl.createFramebuffer();
        gl.bindFramebuffer(gl.FRAMEBUFFER, this.backbuffer);
        const color = gl.createRenderbuffer();
        gl.bindRenderbuffer(gl.RENDERBUFFER, color);
        gl.renderbufferStorage(gl.RENDERBUFFER, gl.RGBA8, this.width, this.height);
        gl.framebufferRenderbuffer(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.RENDERBUFFER, color);
        const depth = gl.createRenderbuffer();
        gl.bindRenderbuffer(gl.RENDERBUFFER, depth);
        gl.renderbufferStorage(gl.RENDERBUFFER, gl.DEPTH_COMPONENT16, this.width, this.height);
        gl.framebufferRenderbuffer(gl.FRAMEBUFFER, gl.DEPTH_ATTACHMENT, gl.RENDERBUFFER, depth);
        gl.bindRenderbuffer(gl.RENDERBUFFER, null);
        if (gl.checkFramebufferStatus(gl.FRAMEBUFFER) !== gl.FRAMEBUFFER_COMPLETE) {
            throw new Error("Could not initialize the game backbuffer.");
        }
        this.notify = notify;
        this.reported = new Set();
        this.program = makeProgram(gl);
        gl.useProgram(this.program);
        this.uploadedUniforms = Object.create(null);
        this.uniform = Object.fromEntries([
            "modelview", "projection", "textureMatrix0", "textureMatrix1",
            "image0", "image1", "env0", "env1", "alphaFunc", "alphaRef",
            "fogMode", "fogStart", "fogEnd", "fogDensity", "fogColor",
        ].map((name) => [name, gl.getUniformLocation(this.program, name)]));
        gl.uniform1i(this.uniform.image0, 0);
        gl.uniform1i(this.uniform.image1, 1);
        this.buffers = arrays.map(() => gl.createBuffer());
        this.vertexScratch = arrays.map(() => new Float32Array(0));
        this.vertexArrayEnabled = [false, false, false, false];
        this.attributeConstants = arrays.map(() => defaultAttribute);
        this.indexBuffer = gl.createBuffer();
        this.modelview = [identity()];
        this.projection = [identity()];
        this.units = Array.from({length: 2}, () => ({
            enabled: false, matrix: [identity()], env: 0x2100, bound: 0, array: undefined,
        }));
        this.mode = MODELVIEW;
        this.activeUnit = 0;
        this.clientUnit = 0;
        this.pointers = new Map();
        this.enabled = new Set();
        this.scissorEnabled = false;
        this.textures = new Map();
        this.nextTexture = 1;
        this.color = [1, 1, 1, 1];
        this.alphaFunc = 0x0207;
        this.alphaRef = 0;
        this.fog = {mode: 0x0800, color: [0, 0, 0, 0], density: 1, start: 0, end: 1};
        this.unpackAlignment = 4;
    }

    present() {
        const gl = this.gl;
        const scissor = this.scissorEnabled;
        if (scissor) gl.disable(gl.SCISSOR_TEST);
        gl.bindFramebuffer(gl.DRAW_FRAMEBUFFER, null);
        gl.blitFramebuffer(0, 0, this.width, this.height, 0, 0, this.width, this.height,
            gl.COLOR_BUFFER_BIT, gl.NEAREST);
        gl.bindFramebuffer(gl.DRAW_FRAMEBUFFER, this.backbuffer);
        if (scissor) gl.enable(gl.SCISSOR_TEST);
        if (this.limitFrameQueue) {
            const fence = gl.fenceSync(gl.SYNC_GPU_COMMANDS_COMPLETE, 0);
            if (fence) this.frameFences.push(fence);
        }
        gl.flush();
    }

    setRacePacing(enabled) {
        if (this.limitFrameQueue === enabled) return;
        this.limitFrameQueue = enabled;
        if (!enabled) {
            for (const fence of this.frameFences) this.gl.deleteSync(fence);
            this.frameFences.length = 0;
        }
    }

    readyForFrame() {
        const gl = this.gl;
        // Let the GPU overlap two frames with emulation. A deeper queue can
        // make a subsequent WebGL call block the worker and delay input.
        if (this.frameFences.length < 2) return true;
        const fence = this.frameFences[0];
        if (gl.clientWaitSync(fence, 0, 0) === gl.TIMEOUT_EXPIRED) return false;
        gl.deleteSync(fence);
        this.frameFences.shift();
        return true;
    }

    report(message) {
        if (this.reported.has(message)) return;
        this.reported.add(message);
        this.notify("log", {message});
    }

    stack() {
        if (this.mode === PROJECTION) return this.projection;
        if (this.mode === TEXTURE) return this.units[this.activeUnit].matrix;
        return this.modelview;
    }

    setMatrix(matrix, compose = false) {
        const stack = this.stack();
        stack[stack.length - 1] = compose ? multiply(stack.at(-1), matrix) : matrix;
    }

    call(name, args, memory, base) {
        const gl = this.gl;
        const a = args[0], b = args[1], c = args[2], d = args[3];
        if (this.view?.buffer !== memory) this.view = new DataView(memory);
        const view = this.view;
        const unit = this.units[this.activeUnit];
        const client = this.units[this.clientUnit];
        if (direct.has(name)) {
            gl[name.slice(2, 3).toLowerCase() + name.slice(3)](...args.subarray(0, directLength[name]));
            return;
        }
        switch (name) {
            case "eglSwapBuffers": this.present(); break;
            case "glClearColor": gl.clearColor(...Array.from(args.subarray(0, 4), f32)); break;
            case "glClearColorx": gl.clearColor(fixed(a), fixed(b), fixed(c), fixed(d)); break;
            case "glColor4f": this.color = [a, b, c, d].map(f32); break;
            case "glAlphaFunc": this.alphaFunc = a; this.alphaRef = f32(b); break;
            case "glPolygonOffset": gl.polygonOffset(f32(a), f32(b)); break;
            case "glEnable":
            case "glDisable": {
                const enabled = name === "glEnable";
                if (a === TEXTURE_2D) unit.enabled = enabled;
                else if (a === ALPHA_TEST || a === FOG) this.toggle(this.enabled, a, enabled);
                else if ([gl.BLEND, gl.CULL_FACE, gl.DEPTH_TEST, gl.DITHER, gl.POLYGON_OFFSET_FILL,
                    gl.SAMPLE_ALPHA_TO_COVERAGE, gl.SAMPLE_COVERAGE, gl.SCISSOR_TEST, gl.STENCIL_TEST].includes(a)) {
                    if (a === gl.SCISSOR_TEST) this.scissorEnabled = enabled;
                    if (enabled) gl.enable(a);
                    else gl.disable(a);
                } else if (enabled) this.report(`Unsupported GLES capability 0x${a.toString(16)}`);
                break;
            }
            case "glActiveTexture":
                if (this.units[a - TEXTURE0]) {
                    this.activeUnit = a - TEXTURE0;
                    gl.activeTexture(a);
                }
                break;
            case "glClientActiveTexture":
                if (this.units[a - TEXTURE0]) this.clientUnit = a - TEXTURE0;
                break;
            case "glEnableClientState":
            case "glDisableClientState":
                this.toggle(this.enabled, a === 0x8078 ? a + this.clientUnit : a, name === "glEnableClientState");
                break;
            case "glVertexPointer":
            case "glColorPointer":
                this.pointers.set(name === "glVertexPointer" ? 0x8074 : 0x8076, [a, b, c, d]);
                break;
            case "glTexCoordPointer": client.array = [a, b, c, d]; break;
            case "glMatrixMode": this.mode = a; break;
            case "glLoadIdentity": this.setMatrix(identity()); break;
            case "glPushMatrix": this.stack().push(this.stack().at(-1).slice()); break;
            case "glPopMatrix": if (this.stack().length > 1) this.stack().pop(); break;
            case "glLoadMatrixf":
            case "glMultMatrixf":
                this.setMatrix(Array.from({length: 16}, (_, i) => view.getFloat32(base + a + i * 4, true)),
                    name === "glMultMatrixf");
                break;
            case "glGetFloatv": {
                const matrix = a === 0x0ba7 ? this.projection.at(-1) :
                    a === 0x0ba8 ? unit.matrix.at(-1) : this.modelview.at(-1);
                matrix.forEach((value, i) => view.setFloat32(base + b + i * 4, value, true));
                break;
            }
            case "glTranslatef": {
                const matrix = identity();
                [matrix[12], matrix[13], matrix[14]] = [a, b, c].map(f32);
                this.setMatrix(matrix, true);
                break;
            }
            case "glScalef": {
                const matrix = identity();
                [matrix[0], matrix[5], matrix[10]] = [a, b, c].map(f32);
                this.setMatrix(matrix, true);
                break;
            }
            case "glRotatef": {
                const length = Math.hypot(f32(b), f32(c), f32(d));
                if (!length) break;
                const [x, y, z] = [b, c, d].map((value) => f32(value) / length);
                const angle = f32(a) * Math.PI / 180;
                const cos = Math.cos(angle);
                const sin = Math.sin(angle);
                const inv = 1 - cos;
                this.setMatrix([
                    x*x*inv+cos, y*x*inv+z*sin, z*x*inv-y*sin, 0,
                    x*y*inv-z*sin, y*y*inv+cos, z*y*inv+x*sin, 0,
                    x*z*inv+y*sin, y*z*inv-x*sin, z*z*inv+cos, 0,
                    0, 0, 0, 1,
                ], true);
                break;
            }
            case "glOrthof": {
                const [left, right, bottom, top, near, far] = [...args.subarray(0, 6)].map(f32);
                this.setMatrix([
                    2/(right-left), 0, 0, 0, 0, 2/(top-bottom), 0, 0,
                    0, 0, -2/(far-near), 0, -(right+left)/(right-left),
                    -(top+bottom)/(top-bottom), -(far+near)/(far-near), 1,
                ], true);
                break;
            }
            case "glGenTextures":
                for (let i = 0; i < a; i++) view.setUint32(base + b + 4*i, this.nextTexture++, true);
                break;
            case "glBindTexture":
                if (b && !this.textures.has(b)) this.textures.set(b, gl.createTexture());
                unit.bound = b;
                gl.bindTexture(a, this.textures.get(b) ?? null);
                break;
            case "glDeleteTextures":
                for (let i = 0; i < a; i++) {
                    const id = view.getUint32(base + b + 4*i, true);
                    gl.deleteTexture(this.textures.get(id) ?? null);
                    this.textures.delete(id);
                }
                break;
            case "glTexEnvf":
            case "glTexEnvx":
            case "glTexEnvi":
                if (b === 0x2200) unit.env = name === "glTexEnvf" ? f32(c) : c;
                break;
            case "glTexParameterf":
            case "glTexParameterx":
                gl.texParameteri(a, b, name === "glTexParameterf" ? f32(c) : c);
                break;
            case "glPixelStorei":
                if (a === gl.UNPACK_ALIGNMENT) this.unpackAlignment = b;
                gl.pixelStorei(a, b);
                break;
            case "glTexImage2D":
            case "glTexSubImage2D":
                this.upload(name, args, memory, base);
                break;
            case "glCompressedTexImage2D": {
                const [target, level, codec, width, height, border, size, pixels] = args;
                const supported = gl.getParameter(gl.COMPRESSED_TEXTURE_FORMATS);
                if (!supported.includes(codec)) {
                    this.report(`Unsupported compressed GLES texture 0x${codec.toString(16)}`);
                    break;
                }
                gl.compressedTexImage2D(target, level, codec, width, height, border,
                    new Uint8Array(memory, base + pixels, size));
                break;
            }
            case "glFogf":
            case "glFogfv":
            case "glFogx": {
                const value = name === "glFogfv" ? view.getFloat32(base + b, true) :
                    name === "glFogx" && a === 0x0b65 ? b : name === "glFogx" ? fixed(b) : f32(b);
                if (a === 0x0b65) this.fog.mode = value;
                if (a === 0x0b62) this.fog.density = value;
                if (a === 0x0b63) this.fog.start = value;
                if (a === 0x0b64) this.fog.end = value;
                if (a === 0x0b66 && name === "glFogfv") {
                    this.fog.color = Array.from({length: 4}, (_, i) => view.getFloat32(base + b + 4*i, true));
                }
                break;
            }
            case "glDrawArrays":
                this.draw(a, c, b, view, base);
                break;
            case "glDrawElements":
                if (c === gl.UNSIGNED_BYTE || c === gl.UNSIGNED_SHORT) {
                    this.draw(a, b, 0, view, base, c, base + d);
                } else {
                    this.report(`Unsupported GLES index format 0x${c.toString(16)}`);
                }
                break;
            case "glNormalPointer":
            case "glShadeModel":
                break;
            default: this.report(`Unsupported GLES call ${name}`);
        }
    }

    toggle(set, key, enabled) {
        if (enabled) set.add(key);
        else set.delete(key);
    }

    upload(name, args, memory, base) {
        const gl = this.gl;
        const [target, level, a, b, c, d, format, type, pointer] = args;
        const sub = name === "glTexSubImage2D";
        const width = sub ? c : b;
        const height = sub ? d : c;
        const uploadType = type === gl.UNSIGNED_BYTE ? Uint8Array : Uint16Array;
        const channels = new Map([[gl.RGBA, 4], [gl.RGB, 3], [gl.LUMINANCE_ALPHA, 2]]);
        const pixelSize = type === gl.UNSIGNED_BYTE ? channels.get(format) ?? 1 : 2;
        const row = width * pixelSize;
        const paddedRow = Math.ceil(row / this.unpackAlignment) * this.unpackAlignment;
        const size = height ? (height - 1) * paddedRow + row : 0;
        const pixels = pointer ? new uploadType(memory, base + pointer, size / uploadType.BYTES_PER_ELEMENT) : null;
        if (sub) gl.texSubImage2D(target, level, a, b, width, height, format, type, pixels);
        else gl.texImage2D(target, level, a, width, height, d, format, type, pixels);
    }

    uploadUniform(name, value, method) {
        if (this.uploadedUniforms[name] === value) return;
        this.uploadedUniforms[name] = value;
        this.gl[method](this.uniform[name], value);
    }

    uploadMatrix(name, value) {
        const previous = this.uploadedUniforms[name];
        if (previous === value) return;
        this.uploadedUniforms[name] = value;
        if (previous && value.every((element, index) => element === previous[index])) return;
        this.gl.uniformMatrix4fv(this.uniform[name], false, value);
    }

    draw(mode, count, first, view, base, indexType, indexOffset) {
        if (count === 0 || !this.enabled.has(arrays[0]) || count > 1_000_000) return;
        const gl = this.gl;
        const indexBytes = indexType === gl.UNSIGNED_SHORT ? 2 : 1;
        let indexed = false;
        let vertices = count;
        if (indexType) {
            let end = 0;
            for (let i = 0; i < count; i++) {
                const index = indexBytes === 2 ? view.getUint16(indexOffset + 2 * i, true) :
                    view.getUint8(indexOffset + i);
                end = Math.max(end, index + 1);
            }
            // Dense meshes reuse vertices on the GPU. Expand sparse meshes
            // to avoid uploading a large range of unused guest memory.
            // WebGL 2 reserves the largest index for primitive restart.
            const restart = indexBytes === 2 ? 0xffff : 0xff;
            indexed = end <= count * 2 && end <= restart;
            if (indexed) {
                vertices = end;
                gl.bindBuffer(gl.ELEMENT_ARRAY_BUFFER, this.indexBuffer);
                gl.bufferData(gl.ELEMENT_ARRAY_BUFFER,
                    new Uint8Array(view.buffer, indexOffset, count * indexBytes), gl.STREAM_DRAW);
            }
        }
        for (let attribute = 0; attribute < arrays.length; attribute++) {
            const key = arrays[attribute];
            const descriptor = attribute < 2 ? this.pointers.get(key) : this.units[attribute - 2].array;
            if (!descriptor || !this.enabled.has(key)) {
                if (this.vertexArrayEnabled[attribute]) {
                    gl.disableVertexAttribArray(attribute);
                    this.vertexArrayEnabled[attribute] = false;
                }
                const value = attribute === 1 ? this.color : defaultAttribute;
                if (this.attributeConstants[attribute] !== value) {
                    gl.vertexAttrib4fv(attribute, value);
                    this.attributeConstants[attribute] = value;
                }
                continue;
            }
            const [components, type, stride, pointer] = descriptor;
            const bytes = componentSize.get(type);
            if (!bytes || components < 1 || components > 4) {
                this.report(`Unsupported GLES vertex array ${components}/${type}`);
                return;
            }
            const step = stride || components * bytes;
            gl.bindBuffer(gl.ARRAY_BUFFER, this.buffers[attribute]);
            if (!this.vertexArrayEnabled[attribute]) {
                gl.enableVertexAttribArray(attribute);
                this.vertexArrayEnabled[attribute] = true;
            }
            if ((!indexType || indexed) && type !== FIXED && step <= 255 && step % bytes === 0) {
                const offset = base + pointer + first * step;
                const span = (vertices - 1) * step + components * bytes;
                gl.bufferData(gl.ARRAY_BUFFER, new Uint8Array(view.buffer, offset, span), gl.STREAM_DRAW);
                gl.vertexAttribPointer(attribute, components, type, attribute === 1, stride, 0);
                continue;
            }
            const length = vertices * components;
            let values = this.vertexScratch[attribute];
            if (values.length < length) {
                values = this.vertexScratch[attribute] = new Float32Array(Math.max(length, values.length * 2));
            }
            for (let vertex = 0; vertex < vertices; vertex++) {
                let index = first + vertex;
                if (indexType && !indexed) {
                    index = indexBytes === 2 ? view.getUint16(indexOffset + 2 * vertex, true) :
                        view.getUint8(indexOffset + vertex);
                }
                const address = base + pointer + index * step;
                for (let component = 0; component < components; component++) {
                    values[vertex * components + component] =
                        readComponent(view, address + component * bytes, type, attribute === 1);
                }
            }
            gl.bufferData(gl.ARRAY_BUFFER, values, gl.STREAM_DRAW, 0, length);
            gl.vertexAttribPointer(attribute, components, gl.FLOAT, false, 0, 0);
        }
        this.uploadMatrix("modelview", this.modelview.at(-1));
        this.uploadMatrix("projection", this.projection.at(-1));
        for (let index = 0; index < this.units.length; index++) {
            const unit = this.units[index];
            this.uploadMatrix("textureMatrix" + index, unit.matrix.at(-1));
            this.uploadUniform("env" + index, unit.enabled && unit.bound ? unit.env : 0, "uniform1i");
        }
        this.uploadUniform("alphaFunc", this.enabled.has(ALPHA_TEST) ? this.alphaFunc : 0x0207, "uniform1i");
        this.uploadUniform("alphaRef", this.alphaRef, "uniform1f");
        const fog = this.fog;
        this.uploadUniform("fogMode", this.enabled.has(FOG) ? fog.mode : 0, "uniform1i");
        this.uploadUniform("fogStart", fog.start, "uniform1f");
        this.uploadUniform("fogEnd", fog.end, "uniform1f");
        this.uploadUniform("fogDensity", fog.density, "uniform1f");
        this.uploadUniform("fogColor", fog.color, "uniform4fv");
        if (indexed) gl.drawElements(mode, count, indexType, 0);
        else gl.drawArrays(mode, 0, count);
    }
}
