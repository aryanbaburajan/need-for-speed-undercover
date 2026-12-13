//! PlayBook imports backed by browser services or QNX-compatible HLE.

use super::{Flow, HleFn};
use crate::{mem::Memory, Emu};
use std::collections::{HashMap, VecDeque};

pub const WIDTH: u32 = 1024;
pub const HEIGHT: u32 = 600;

#[derive(Default)]
pub struct Qnx {
    next_handle: u32,
    gl_strings: HashMap<u32, u32>,
    window_format: u32,
    touches: VecDeque<[u32; 4]>,
    touch: Option<[u32; 4]>,
    pps_record: Option<String>,
    steering_target: f64,
    countersteer_until: u64,
    pub keyboard_brake: bool,
    pub nitro_requested: bool,
    pub pause_requested: bool,
    pub race_update_frame: Option<u64>,
    keyboard_braked_car: Option<u32>,
    media: HashMap<u32, Media>,
    pcm: HashMap<u32, Pcm>,
    mixers: HashMap<u32, u32>,
}

impl Qnx {
    pub fn set_steering(&mut self, direction: i32, heavy: bool, frame: u64) {
        let target = f64::from(direction.clamp(-1, 1)) * if heavy { 0.90 } else { 0.42 };
        if self.steering_target != target {
            self.countersteer_until = if heavy && direction != 0 {
                frame + 2
            } else {
                frame
            };
            self.steering_target = target;
        }
    }

    pub fn steering_angle(&self, frame: u64) -> f64 {
        if frame < self.countersteer_until {
            -self.steering_target
        } else {
            self.steering_target
        }
    }
}

const PCM_FRAGMENT: u32 = 1024;
const PCM_FRAGMENTS: u32 = 16;
const PCM_START_DELAY_MS: f64 = 18.0;
const PCM_REFILL_GRACE_MS: f64 = 100.0;

struct Pcm {
    rate: u32,
    channels: u32,
    playback_rate: u32,
    gain: f32,
    fragments: VecDeque<f64>,
    play_cursor: u32,
    playing: bool,
    empty_since: Option<f64>,
}

impl Default for Pcm {
    fn default() -> Self {
        Self {
            rate: 22050,
            channels: 1,
            playback_rate: 22050,
            gain: 1.0,
            fragments: VecDeque::new(),
            play_cursor: 0,
            playing: false,
            empty_since: None,
        }
    }
}

impl Pcm {
    fn advance(&mut self, now: f64) {
        while self.fragments.front().is_some_and(|&end| end <= now) {
            self.fragments.pop_front();
            self.play_cursor = (self.play_cursor + 1) % PCM_FRAGMENTS;
        }
    }

    fn write_status(&mut self, mem: &mut Memory, status: u32, now: f64) {
        self.advance(now);
        // Give the guest a chance to refill an empty queue. Its WAV player
        // needs a running status to rewind a loop at the end of the sample.
        let drained = self.fragments.is_empty()
            && now - *self.empty_since.get_or_insert(now) >= PCM_REFILL_GRACE_MS;
        let state = match (self.playing, drained) {
            (false, _) => 2,    // Prepared
            (true, false) => 3, // Running
            (true, true) => 4,  // Underrun
        };
        mem.w32(status + 8, state);
        // The guest compares the playback fragment index against its write cursor.
        mem.w32(status + 32, self.play_cursor);
    }
}

#[derive(Default)]
struct Media {
    name: String,
    path: String,
    playing: bool,
    metadata: Option<&'static [u8]>,
    outputs: u32,
}

pub fn media_finished(emu: &mut Emu, context: u32) {
    if let Some(media) = emu.hle.qnx.media.get_mut(&context) {
        media.playing = false;
    }
}

pub fn media_state(qnx: &Qnx, name: &str) -> Option<&'static [u8]> {
    let (context, property) = name.split_once('/')?;
    let media = qnx.media.values().find(|value| value.name == context)?;
    match property {
        "state" if media.playing => Some(b"state::playing\n\0"),
        "state" => Some(b"state::stopped\n\0"),
        "metadata" => Some(media.metadata.unwrap_or(b"\0")),
        "status" => Some(b"\0"),
        _ => None,
    }
}

pub fn apply_race_shortcuts(emu: &mut Emu, scene: u32) {
    // SceneGame::inMainState checks for driving state 6.
    let driving = emu.mem.r32(scene + 360) == 6;
    emu.hle.qnx.race_update_frame = driving.then_some(emu.frames());
    let qnx = &mut emu.hle.qnx;
    let pause = std::mem::take(&mut qnx.pause_requested);
    let nitro = std::mem::take(&mut qnx.nitro_requested);
    if !pause && !nitro {
        return;
    }

    if !driving {
        return;
    }

    let menu = emu.mem.r32(scene + 388);
    if pause {
        match menu {
            0 => {
                emu.call_nested(0x19c604, &[scene, 0]); // pointerStateTransition
                emu.call_nested(0x1abbd0, &[scene, 1]); // menuStateTransition
            }
            1 => {
                emu.call_nested(0x19bcec, &[scene]); // processMenuBack
            }
            _ => {}
        }
        return;
    }

    // Match the original upward swipe's gauge and vehicle-state checks.
    let car = emu.mem.r32(scene + 1048);
    const BLOCKED_BOOST_FLAGS: u32 = 0x2000 | 0x20000 | 0xc0000;
    if menu == 0
        && car != 0
        && emu.mem.r8(scene + 2196) == 0
        && emu.mem.r32(scene + 1152) as i32 > 20 << 16
        && emu.mem.r32(car + 20) & BLOCKED_BOOST_FLAGS == 0
    {
        emu.call_nested(0x1ecb00, &[car, 1]); // TrackObject::setBoosting
        emu.mem.w8(scene + 328, 0);
        if !matches!(emu.mem.r32(scene + 2136), 0 | 5) {
            emu.call_nested(0x1a3280, &[scene]); // endDriftMiniGame
        }
    }
}

impl Qnx {
    pub fn apply_keyboard_brake(&mut self, mem: &mut Memory, scene: u32) {
        // The original long-press brake sets this flag on the player TrackObject.
        let car = mem.r32(scene + 1048);
        if car == 0 {
            self.keyboard_braked_car = None;
            return;
        }
        let flags = mem.r32(car + 20);
        const BRAKING: u32 = 0x400;
        if self.keyboard_brake {
            if flags & BRAKING == 0 {
                self.keyboard_braked_car = Some(car);
                mem.w32(car + 20, flags | BRAKING);
            }
        } else if self.keyboard_braked_car.take() == Some(car) && mem.r32(scene + 68) != 2 {
            // Touch state 2 also holds the brake. Leave it active until touch-up.
            mem.w32(car + 20, flags & !BRAKING);
        }
    }

    pub fn push_touch(&mut self, phase: u32, id: u32, x: u32, y: u32) {
        let kind = match phase {
            0 => 0x64,
            1 => 0x65,
            2 => 0x66,
            _ => return,
        };
        if self.touches.len() >= 128 {
            self.touches.pop_front();
        }
        self.touches
            .push_back([kind, id, x.min(WIDTH - 1), y.min(HEIGHT - 1)]);
    }
}

pub fn register(registry: &mut HashMap<&'static str, HleFn>) {
    for name in [
        "_ZNSt6_WinitC1Ev",
        "_ZNSt6_WinitD1Ev",
        "_ZNSt8ios_base4InitC1Ev",
        "_ZNSt8ios_base4InitD1Ev",
        "__register_frame_info",
        "__deregister_frame_info",
        "flockfile",
        "funlockfile",
        "pthread_mutexattr_init",
        "pthread_mutexattr_destroy",
        "pthread_mutexattr_settype",
        "pthread_setschedparam",
    ] {
        registry.insert(name, success);
    }
    for name in [
        "screen_create_context",
        "screen_create_window",
        "screen_create_window_type",
        "screen_create_event",
        "screen_create_pixmap",
    ] {
        registry.insert(name, create_handle);
    }
    for name in [
        "screen_destroy_context",
        "screen_destroy_event",
        "screen_destroy_window",
        "screen_destroy_window_buffers",
        "screen_create_pixmap_buffer",
        "screen_create_window_buffers",
        "screen_create_window_group",
        "screen_join_window_group",
        "screen_flush_context",
        "screen_set_pixmap_property_iv",
        "screen_set_window_property_pv",
    ] {
        registry.insert(name, success);
    }
    for name in [
        "screen_get_context_property_iv",
        "screen_get_context_property_pv",
        "screen_get_display_property_iv",
        "screen_get_event_property_iv",
        "screen_get_window_property_iv",
    ] {
        registry.insert(name, screen_property);
    }
    registry.insert("screen_set_window_property_iv", set_window_property);
    registry.insert("screen_get_event", screen_get_event);
    registry.insert("ionotify", ionotify);
    registry.insert("pps_decoder_parse_pps_str", pps_parse);
    registry.insert("pps_decoder_get_string", pps_string);
    for name in [
        "pps_decoder_initialize",
        "pps_decoder_cleanup",
        "pps_decoder_push",
        "pps_decoder_pop",
        "pps_encoder_initialize",
        "pps_encoder_cleanup",
        "pps_encoder_reset",
        "pps_encoder_add_string",
    ] {
        registry.insert(name, success);
    }
    registry.insert("pps_encoder_buffer", success);
    registry.insert("pps_encoder_length", success);

    for name in [
        "eglGetDisplay",
        "eglCreateContext",
        "eglCreateWindowSurface",
        "eglDestroyContext",
        "eglDestroySurface",
        "eglMakeCurrent",
        "eglReleaseThread",
        "eglSwapInterval",
        "eglTerminate",
    ] {
        registry.insert(name, egl_true);
    }
    registry.insert("eglInitialize", egl_initialize);
    registry.insert("eglGetConfigAttrib", egl_get_config_attrib);
    registry.insert("eglGetConfigs", egl_get_configs);
    registry.insert("eglGetProcAddress", egl_get_proc_address);
    registry.insert("eglSwapBuffers", egl_swap_buffers);

    for name in [
        "glActiveTexture",
        "glAlphaFunc",
        "glBindTexture",
        "glBlendFunc",
        "glClear",
        "glClearColor",
        "glClearColorx",
        "glClientActiveTexture",
        "glColor4f",
        "glColorMask",
        "glColorPointer",
        "glCompressedTexImage2D",
        "glCullFace",
        "glCurrentPaletteMatrixOES",
        "glDeleteTextures",
        "glDepthMask",
        "glDisable",
        "glDisableClientState",
        "glDrawArrays",
        "glDrawElements",
        "glEnable",
        "glEnableClientState",
        "glFogf",
        "glFogfv",
        "glFogx",
        "glFrontFace",
        "glGenTextures",
        "glGetFloatv",
        "glLoadIdentity",
        "glLoadMatrixf",
        "glLoadPaletteFromModelViewMatrixOES",
        "glMatrixIndexPointerOES",
        "glMatrixMode",
        "glMultMatrixf",
        "glNormalPointer",
        "glOrthof",
        "glPixelStorei",
        "glPolygonOffset",
        "glPopMatrix",
        "glPushMatrix",
        "glRotatef",
        "glScalef",
        "glScissor",
        "glShadeModel",
        "glTexCoordPointer",
        "glTexEnvf",
        "glTexEnvi",
        "glTexEnvx",
        "glTexImage2D",
        "glTexParameterf",
        "glTexParameterx",
        "glTexSubImage2D",
        "glTranslatef",
        "glVertexPointer",
        "glViewport",
        "glWeightPointerOES",
    ] {
        registry.insert(name, graphics);
    }
    registry.insert("glGetString", gl_get_string);
    registry.insert("glCompressedTexImage2D", gl_compressed_texture);
    registry.insert("delay", delay);
    registry.insert("devctl", unsupported_device);
    registry.insert("perror", perror);
    registry.insert("statvfs", statvfs);
    registry.insert("snd_pcm_open_preferred", pcm_open);
    registry.insert("snd_pcm_open_name", pcm_open);
    registry.insert("snd_pcm_plugin_write", pcm_write);
    registry.insert("mmr_connect", egl_true);
    registry.insert("mmr_context_create", media_create);
    registry.insert("mmr_context_destroy", media_destroy);
    registry.insert("mmr_output_attach", media_attach_output);
    registry.insert("mmr_input_attach", media_attach_input);
    registry.insert("mmr_input_detach", media_detach_input);
    registry.insert("mmr_play", media_play);
    registry.insert("mmr_stop", media_stop);
    registry.insert("mmr_seek", media_seek);
    for name in [
        "mmr_error_info",
        "mmr_output_parameters",
        "mmr_output_detach",
    ] {
        registry.insert(name, success);
    }
    registry.insert("strm_dict_new", egl_true);
    registry.insert("strm_dict_set", egl_true);
    for name in [
        "snd_pcm_info",
        "snd_pcm_plugin_set_src_mode",
        "snd_pcm_nonblock_mode",
    ] {
        registry.insert(name, success);
    }
    registry.insert("snd_pcm_close", pcm_close);
    registry.insert("snd_pcm_plugin_info", pcm_info);
    registry.insert("snd_pcm_plugin_params", pcm_params);
    registry.insert("snd_pcm_plugin_setup", pcm_setup);
    registry.insert("snd_pcm_plugin_prepare", pcm_reset);
    registry.insert("snd_pcm_playback_pause", pcm_reset);
    registry.insert("snd_pcm_playback_go", pcm_go);
    registry.insert("snd_pcm_playback_resume", pcm_go);
    registry.insert("snd_pcm_plugin_update_src", pcm_fragment);
    registry.insert("snd_pcm_plugin_playback_drain", pcm_drain);
    registry.insert("snd_pcm_playback_drain", pcm_drain);
    registry.insert("snd_pcm_plugin_status", pcm_status);
    registry.insert("snd_mixer_open", mixer_open);
    registry.insert("snd_strerror", snd_strerror);
    registry.insert("snd_mixer_close", mixer_close);
    registry.insert("snd_mixer_set_filter", success);
    registry.insert("snd_mixer_group_read", mixer_read);
    registry.insert("snd_mixer_group_write", mixer_write);
    registry.insert("img_lib_attach", create_handle);
    registry.insert("img_lib_detach", success);
    registry.insert("img_load_file", img_load_file);
    registry.insert("img_convert_data", img_convert_data);
    registry.insert("realpath", realpath);
    registry.insert("valloc", valloc);
    registry.insert("_FLog", qnx_log);
    registry.insert("__aeabi_f2lz", f2lz);
    registry.insert("__aeabi_d2lz", d2lz);
}

fn success(emu: &mut Emu) -> Flow {
    emu.ret(0);
    Flow::Ret
}

fn delay(emu: &mut Emu) -> Flow {
    super::thread::sleep_ms(emu, f64::from(emu.arg(0)))
}

fn valloc(emu: &mut Emu) -> Flow {
    let size = emu.arg(0);
    let address = emu.hle.heap.memalign(&mut emu.mem, 4096, size);
    emu.ret(address);
    Flow::Ret
}

fn qnx_log(emu: &mut Emu) -> Flow {
    let x = emu.arg_f32(0);
    emu.ret_f32(match emu.arg(1) {
        1 => x.log10(),
        2 => x.log2(),
        _ => x.ln(),
    });
    Flow::Ret
}

fn f2lz(emu: &mut Emu) -> Flow {
    emu.ret64(emu.arg_f32(0) as i64 as u64);
    Flow::Ret
}

fn d2lz(emu: &mut Emu) -> Flow {
    emu.ret64(emu.arg_f64(0) as i64 as u64);
    Flow::Ret
}

fn realpath(emu: &mut Emu) -> Flow {
    let path = emu.mem.cstr(emu.arg(0));
    let path = match path.strip_prefix("./") {
        Some(relative) => format!("/{relative}"),
        None if path == "." => "/".to_string(),
        None => path,
    };
    let mut address = emu.arg(1);
    if address == 0 {
        address = emu.hle.heap.malloc(&mut emu.mem, path.len() as u32 + 1);
    }
    if address != 0 {
        emu.mem.write_bytes(address, path.as_bytes());
        emu.mem.w8(address + path.len() as u32, 0);
    }
    emu.ret(address);
    Flow::Ret
}

fn active_import(emu: &Emu) -> String {
    emu.hle
        .thunk_name((emu.cpu.pc - crate::mem::THUNK_BASE) / 4)
        .to_string()
}

fn create_handle(emu: &mut Emu) -> Flow {
    emu.hle.qnx.next_handle += 1;
    emu.mem.w32(emu.arg(0), 0x100 + emu.hle.qnx.next_handle);
    success(emu)
}

fn screen_property(emu: &mut Emu) -> Flow {
    let property = emu.arg(1);
    let output = emu.arg(2);
    let name = active_import(emu);
    let values: &[u32] = match (name.as_str(), property) {
        ("screen_get_context_property_iv", 0x3b) => &[1],
        ("screen_get_context_property_pv", 0x3c) => &[1],
        ("screen_get_display_property_iv", 0x2f) => &[1],
        ("screen_get_display_property_iv", 0x40) => &[1],
        ("screen_get_display_property_iv", 0x28) => &[WIDTH, HEIGHT],
        ("screen_get_window_property_iv", 0x0e) => &[emu.hle.qnx.window_format],
        ("screen_get_window_property_iv", 0x33) => &[1],
        ("screen_get_event_property_iv", 0x2f) => &[emu.hle.qnx.touch.map_or(0, |touch| touch[0])],
        ("screen_get_event_property_iv", 0x49) => &[emu.hle.qnx.touch.map_or(0, |touch| touch[1])],
        ("screen_get_event_property_iv", 0x23) => {
            if let Some([_, _, x, y]) = emu.hle.qnx.touch {
                emu.mem.w32(output, x);
                emu.mem.w32(output + 4, y);
            }
            return success(emu);
        }
        _ => return Flow::Fault(format!("unimplemented {name} property {property:#x}")),
    };
    for (index, value) in values.iter().enumerate() {
        emu.mem.w32(output + index as u32 * 4, *value);
    }
    success(emu)
}

fn screen_get_event(emu: &mut Emu) -> Flow {
    emu.hle.qnx.touch = emu.hle.qnx.touches.pop_front();
    success(emu)
}

fn ionotify(emu: &mut Emu) -> Flow {
    emu.ret(if emu.vfs_readable(emu.arg(0) as i32) {
        emu.arg(2)
    } else {
        0
    });
    Flow::Ret
}

fn pps_parse(emu: &mut Emu) -> Flow {
    emu.hle.qnx.pps_record = Some(emu.mem.cstr(emu.arg(1)));
    success(emu)
}

fn pps_string(emu: &mut Emu) -> Flow {
    let key = emu.mem.cstr(emu.arg(1));
    let value = emu.hle.qnx.pps_record.as_ref().and_then(|record| {
        record
            .lines()
            .filter_map(|line| line.split_once("::"))
            .find_map(|(name, value)| (key == name).then_some(value))
    });
    let Some(value) = value else {
        emu.ret(1);
        return Flow::Ret;
    };
    let scratch = emu.hle.scratch;
    emu.mem.write_bytes(scratch, value.as_bytes());
    emu.mem.w8(scratch + value.len() as u32, 0);
    emu.mem.w32(emu.arg(2), scratch);
    success(emu)
}

fn set_window_property(emu: &mut Emu) -> Flow {
    if emu.arg(1) == 0x0e {
        emu.hle.qnx.window_format = emu.mem.r32(emu.arg(2));
    }
    success(emu)
}

fn egl_true(emu: &mut Emu) -> Flow {
    emu.ret(1);
    Flow::Ret
}

fn egl_initialize(emu: &mut Emu) -> Flow {
    for (arg, value) in [(1, 1), (2, 4)] {
        let destination = emu.arg(arg);
        if destination != 0 {
            emu.mem.w32(destination, value);
        }
    }
    egl_true(emu)
}

fn egl_get_configs(emu: &mut Emu) -> Flow {
    if emu.arg(1) != 0 && emu.arg(2) != 0 {
        emu.mem.w32(emu.arg(1), 1);
    }
    emu.mem.w32(emu.arg(3), 1);
    egl_true(emu)
}

fn egl_get_config_attrib(emu: &mut Emu) -> Flow {
    let value = match emu.arg(2) {
        0x3020 => 32,
        0x3021..=0x3024 => 8,
        0x3025 => 24,
        0x3033 => 4,
        0x3040 => 1,
        _ => 0,
    };
    emu.mem.w32(emu.arg(3), value);
    egl_true(emu)
}

fn egl_get_proc_address(emu: &mut Emu) -> Flow {
    let name = emu.mem.cstr(emu.arg(0));
    let address = emu.hle.registered_thunk(&name).unwrap_or(0);
    emu.ret(address);
    Flow::Ret
}

fn graphics(emu: &mut Emu) -> Flow {
    let args = std::array::from_fn(|index| emu.arg(index));
    let name = emu
        .hle
        .thunk_name((emu.cpu.pc - crate::mem::THUNK_BASE) / 4);
    emu.graphics_calls += 1;
    let result = emu.plat.graphics(&mut emu.mem, name, &args);
    emu.ret(result);
    Flow::Ret
}

fn egl_swap_buffers(emu: &mut Emu) -> Flow {
    emu.frames += 1;
    graphics(emu);
    egl_true(emu)
}

fn gl_compressed_texture(emu: &mut Emu) -> Flow {
    use super::texdecode::{decode_etc1, decode_pvrtc, pvrtc_size};

    let [target, level, format, width, height, border, size, source, _] =
        std::array::from_fn(|index| emu.arg(index));
    if !(1..=4096).contains(&width) || !(1..=4096).contains(&height) {
        return Flow::Fault(format!("invalid GLES texture size {width}×{height}"));
    }
    let pixels = match format {
        0x8c00..=0x8c03 => {
            let bytes = size as usize;
            let two_bpp = format & 1 != 0 || bytes == pvrtc_size(width, height, true);
            let expected = pvrtc_size(width, height, two_bpp);
            if bytes < expected {
                emu.log(&format!(
                    "Skipped PVRTC texture {width}×{height} [{format:#x}]: {bytes} bytes, expected {expected}"
                ));
                return success(emu);
            }
            decode_pvrtc(emu.mem.slice(source, expected), width, height, two_bpp)
        }
        0x8d64 => {
            if size < width.div_ceil(4) * height.div_ceil(4) * 8 {
                return Flow::Fault("truncated ETC1 texture".into());
            }
            decode_etc1(emu.mem.slice(source, size as usize), width, height)
        }
        _ => return graphics(emu),
    };
    let dst = emu.hle.heap.malloc(&mut emu.mem, pixels.len() as u32);
    if dst == 0 {
        return Flow::Fault("guest memory exhausted while uploading a texture".into());
    }
    emu.mem.write_bytes(dst, &pixels);
    let args = [
        target, level, 0x1908, width, height, border, 0x1908, 0x1401, dst,
    ];
    emu.graphics_calls += 1;
    emu.plat.graphics(&mut emu.mem, "glTexImage2D", &args);
    emu.hle.heap.free(&mut emu.mem, dst);
    success(emu)
}

fn gl_get_string(emu: &mut Emu) -> Flow {
    let key = emu.arg(0);
    let address = match emu.hle.qnx.gl_strings.get(&key) {
        Some(&address) => address,
        None => {
            let value: &[u8] = match key {
                0x1f00 => b"Browser\0",
                0x1f01 => b"WebGL\0",
                0x1f02 => b"OpenGL ES-CM 1.1\0",
                0x1f03 => b"GL_OES_matrix_palette GL_OES_compressed_ETC1_RGB8_texture\0",
                _ => b"\0",
            };
            let address = emu.hle.static_alloc(value.len() as u32, 1);
            emu.mem.write_bytes(address, value);
            emu.hle.qnx.gl_strings.insert(key, address);
            address
        }
    };
    emu.ret(address);
    Flow::Ret
}

fn unsupported_device(emu: &mut Emu) -> Flow {
    // PlayBook accelerometer sample format and update-rate requests.
    match emu.arg(1) {
        0x40080503 if emu.arg(3) == 8 => {
            emu.mem.w64(emu.arg(2), 0);
            emu.ret(0);
        }
        0x80080501 => emu.ret(0),
        _ => emu.ret(19), // ENODEV
    }
    Flow::Ret
}

fn media_create(emu: &mut Emu) -> Flow {
    let name = emu.mem.cstr(emu.arg(1));
    emu.hle.qnx.next_handle += 1;
    let id = 0x100 + emu.hle.qnx.next_handle;
    emu.hle.qnx.media.insert(
        id,
        Media {
            name,
            ..Media::default()
        },
    );
    emu.ret(id);
    Flow::Ret
}

fn media_destroy(emu: &mut Emu) -> Flow {
    let context = emu.arg(0);
    media_stop(emu);
    emu.hle.qnx.media.remove(&context);
    success(emu)
}

fn media_attach_output(emu: &mut Emu) -> Flow {
    let context = emu.arg(0);
    let Some(media) = emu.hle.qnx.media.get_mut(&context) else {
        return unix_unavailable(emu);
    };
    let output = media.outputs;
    media.outputs += 1;
    emu.ret(output);
    Flow::Ret
}

fn media_attach_input(emu: &mut Emu) -> Flow {
    let path = emu.mem.cstr(emu.arg(1));
    let path = path.strip_prefix("file://").unwrap_or(&path);
    let Some(key) = path.trim_start_matches('/').strip_prefix("app/native/") else {
        return unix_unavailable(emu);
    };
    let context = emu.arg(0);
    let Some(media) = emu.hle.qnx.media.get_mut(&context) else {
        return unix_unavailable(emu);
    };
    media.path = key.to_owned();
    // The jukebox reads duration synchronously while attaching the player.
    // These millisecond durations come from the four MP3s in the supported BAR.
    media.metadata = match key {
        "res/bgm_Airbourne_GirlsInBlack.mp3" => Some(b"md_title_duration::196091\n\0"),
        "res/bgm_FFTL_IOWLBNAP.mp3" => Some(b"md_title_duration::219105\n\0"),
        "res/bgm_Floow_BlameItOnMe.mp3" => Some(b"md_title_duration::233838\n\0"),
        "res/bgm_TheQemists_2Stompbox.mp3" => Some(b"md_title_duration::320277\n\0"),
        _ => None,
    };
    success(emu)
}

fn media_detach_input(emu: &mut Emu) -> Flow {
    let context = emu.arg(0);
    media_stop(emu);
    if let Some(media) = emu.hle.qnx.media.get_mut(&context) {
        media.path.clear();
        media.metadata = None;
    }
    success(emu)
}

fn media_play(emu: &mut Emu) -> Flow {
    let context = emu.arg(0);
    let Some(media) = emu.hle.qnx.media.get_mut(&context) else {
        return unix_unavailable(emu);
    };
    media.playing = !media.path.is_empty();
    if media.playing {
        emu.plat.media("play", context, &media.path);
    }
    success(emu)
}

fn media_stop(emu: &mut Emu) -> Flow {
    let context = emu.arg(0);
    media_finished(emu, context);
    emu.plat.media("stop", context, "");
    success(emu)
}

fn media_seek(emu: &mut Emu) -> Flow {
    let position = emu.mem.cstr(emu.arg(1));
    emu.plat.media("seek", emu.arg(0), &position);
    success(emu)
}

fn statvfs(emu: &mut Emu) -> Flow {
    let destination = emu.arg(1);
    emu.mem.fill(destination, 0, 128);
    emu.mem.w32(destination, 4096);
    emu.mem.w32(destination + 4, 4096);
    emu.mem.w32(destination + 24, 16384);
    success(emu)
}

fn pcm_open(emu: &mut Emu) -> Flow {
    if active_import(emu) == "snd_pcm_open_preferred" {
        if emu.arg(1) != 0 {
            emu.mem.w32(emu.arg(1), 0);
        }
        if emu.arg(2) != 0 {
            emu.mem.w32(emu.arg(2), 0);
        }
    }
    let output = emu.arg(0);
    create_handle(emu);
    let handle = emu.mem.r32(output);
    emu.hle.qnx.pcm.insert(handle, Pcm::default());
    success(emu)
}

fn pcm_close(emu: &mut Emu) -> Flow {
    emu.hle.qnx.pcm.remove(&emu.arg(0));
    success(emu)
}

fn pcm_info(emu: &mut Emu) -> Flow {
    emu.mem.w32(emu.arg(1) + 100, PCM_FRAGMENT);
    success(emu)
}

fn pcm_params(emu: &mut Emu) -> Flow {
    // The PlayBook WAV player fills these fields from the RIFF format header.
    let params = emu.arg(1);
    let rate = emu.mem.r32(params + 32);
    let channels = emu.mem.r32(params + 36);
    if emu.mem.r32(params + 28) != 4
        || !(8000..=96000).contains(&rate)
        || !(1..=2).contains(&channels)
    {
        return unix_unavailable(emu);
    }
    let Some(stream) = emu.hle.qnx.pcm.get_mut(&emu.arg(0)) else {
        return unix_unavailable(emu);
    };
    stream.rate = rate;
    stream.playback_rate = rate;
    stream.channels = channels;
    success(emu)
}

fn pcm_setup(emu: &mut Emu) -> Flow {
    let setup = emu.arg(1);
    let stream = emu.arg(0);
    emu.mem.w32(setup + 456, PCM_FRAGMENT);
    emu.mem.w32(setup + 460, PCM_FRAGMENTS);
    emu.mem.w32(setup + 604, stream);
    let group = emu.mem.r32(setup + 612);
    if group != 0 {
        emu.mem.write_bytes(group + 4, b"PCM\0");
    }
    success(emu)
}

fn pcm_fragment(emu: &mut Emu) -> Flow {
    let pitch = (1.0 + f64::from(emu.arg(2) as i32) / 1000.0).clamp(0.25, 4.0);
    if let Some(stream) = emu.hle.qnx.pcm.get_mut(&emu.arg(0)) {
        stream.playback_rate = (f64::from(stream.rate) * pitch).round() as u32;
    }
    emu.ret(PCM_FRAGMENT);
    Flow::Ret
}

fn pcm_go(emu: &mut Emu) -> Flow {
    if let Some(stream) = emu.hle.qnx.pcm.get_mut(&emu.arg(0)) {
        stream.playing = !stream.fragments.is_empty();
    }
    success(emu)
}

fn pcm_reset(emu: &mut Emu) -> Flow {
    let id = emu.arg(0);
    if let Some(stream) = emu.hle.qnx.pcm.get_mut(&id) {
        stream.playing = false;
        stream.empty_since = None;
        if !stream.fragments.is_empty() {
            // The guest keeps its write cursor across pauses and underrun recovery.
            stream.play_cursor =
                (stream.play_cursor + stream.fragments.len() as u32) % PCM_FRAGMENTS;
            stream.fragments.clear();
            emu.plat
                .pcm(id, stream.rate, stream.channels, stream.gain, &[]);
        }
    }
    success(emu)
}

fn pcm_status(emu: &mut Emu) -> Flow {
    let status = emu.arg(1);
    let now = emu.plat.now_ms();
    let Some(stream) = emu.hle.qnx.pcm.get_mut(&emu.arg(0)) else {
        return unix_unavailable(emu);
    };
    stream.write_status(&mut emu.mem, status, now);
    success(emu)
}

fn pcm_write(emu: &mut Emu) -> Flow {
    let (id, address, bytes) = (emu.arg(0), emu.arg(1), emu.arg(2));
    let now = emu.plat.now_ms();
    let Some(stream) = emu.hle.qnx.pcm.get_mut(&id) else {
        return unix_unavailable(emu);
    };
    if bytes == 0 || bytes > 65536 {
        return success(emu);
    }
    stream.advance(now);
    if stream.fragments.len() >= PCM_FRAGMENTS as usize {
        return success(emu);
    }
    let duration =
        f64::from(bytes) * 1000.0 / f64::from(stream.playback_rate * stream.channels * 2);
    let start = stream
        .fragments
        .back()
        .copied()
        .unwrap_or(now + PCM_START_DELAY_MS);
    stream.fragments.push_back(start + duration);
    stream.playing = true;
    stream.empty_since = None;
    let samples = emu.mem.slice(address, bytes as usize);
    emu.plat.pcm(
        id,
        stream.playback_rate,
        stream.channels,
        stream.gain,
        samples,
    );
    emu.ret(bytes);
    Flow::Ret
}

fn pcm_drain(emu: &mut Emu) -> Flow {
    let now = emu.plat.now_ms();
    let wait = emu
        .hle
        .qnx
        .pcm
        .get(&emu.arg(0))
        .and_then(|stream| stream.fragments.back())
        .map_or(0.0, |end| end - now);
    // Web Audio owns the queued samples after submission. Draining from
    // the game loop must not sleep the guest thread that renders each frame.
    if wait > 0.0 && emu.hle.threads.cur != 0 {
        super::thread::sleep_ms(emu, wait)
    } else {
        success(emu)
    }
}

fn mixer_open(emu: &mut Emu) -> Flow {
    let output = emu.arg(0);
    create_handle(emu);
    let mixer = emu.mem.r32(output);
    emu.hle.qnx.mixers.insert(mixer, emu.arg(2));
    success(emu)
}

fn mixer_close(emu: &mut Emu) -> Flow {
    emu.hle.qnx.mixers.remove(&emu.arg(0));
    success(emu)
}

fn mixer_read(emu: &mut Emu) -> Flow {
    let group = emu.arg(1);
    emu.mem.w32(group + 172, 3);
    emu.mem.w32(group + 176, 0);
    emu.mem.w32(group + 180, 800);
    success(emu)
}

fn mixer_write(emu: &mut Emu) -> Flow {
    let volume = emu.mem.r32(emu.arg(1) + 184).min(800);
    if let Some(id) = emu.hle.qnx.mixers.get(&emu.arg(0)) {
        if let Some(stream) = emu.hle.qnx.pcm.get_mut(id) {
            // The guest mixer expresses attenuation in eighths of its
            // logarithmic volume scale. Zero is the muted endpoint.
            stream.gain = if volume == 0 {
                0.0
            } else {
                10.0_f32.powf((volume as f32 / 800.0 - 1.0) / 0.53151)
            };
        }
    }
    success(emu)
}

fn snd_strerror(emu: &mut Emu) -> Flow {
    let message = match (emu.arg(0) as i32).unsigned_abs() {
        19 => b"Audio device unavailable\0".as_slice(),
        _ => b"Audio device error\0".as_slice(),
    };
    let scratch = emu.hle.scratch;
    emu.mem.write_bytes(scratch, message);
    emu.ret(scratch);
    Flow::Ret
}

fn unix_unavailable(emu: &mut Emu) -> Flow {
    emu.ret((-19i32) as u32);
    Flow::Ret
}

fn perror(emu: &mut Emu) -> Flow {
    let message = emu.mem.cstr(emu.arg(0));
    emu.log(&message);
    Flow::Ret
}

fn img_load_file(emu: &mut Emu) -> Flow {
    let path = emu.mem.cstr(emu.arg(1));
    let Some(key) = path.trim_start_matches('/').strip_prefix("app/native/") else {
        return image_error(&path, "outside the BAR data folder");
    };
    let Some(length) = emu
        .plat
        .file_size(key)
        .filter(|&length| length <= 16 * 1024 * 1024)
    else {
        return image_error(&path, "file missing or too large");
    };
    let mut encoded = vec![0; length as usize];
    if emu.plat.file_read(key, 0, &mut encoded) != encoded.len() {
        return image_error(&path, "short read");
    }
    let mut decoder = png::Decoder::new(std::io::Cursor::new(encoded));
    decoder.set_transformations(
        png::Transformations::normalize_to_color8() | png::Transformations::ALPHA,
    );
    let mut reader = match decoder.read_info() {
        Ok(reader) => reader,
        Err(error) => return image_error(&path, error),
    };
    let Some(size) = reader
        .output_buffer_size()
        .filter(|&size| size <= 16 * 1024 * 1024)
    else {
        return image_error(&path, "invalid image size");
    };
    let mut decoded = vec![0; size];
    let frame = match reader.next_frame(&mut decoded) {
        Ok(frame) => frame,
        Err(error) => return image_error(&path, error),
    };
    let bytes = &decoded[..frame.buffer_size()];
    let rgba = match frame.color_type {
        png::ColorType::Rgba => bytes.to_vec(),
        png::ColorType::Rgb => bytes
            .chunks_exact(3)
            .flat_map(|p| [p[0], p[1], p[2], 255])
            .collect(),
        png::ColorType::GrayscaleAlpha => bytes
            .chunks_exact(2)
            .flat_map(|p| [p[0], p[0], p[0], p[1]])
            .collect(),
        png::ColorType::Grayscale => bytes.iter().flat_map(|&v| [v, v, v, 255]).collect(),
        _ => return image_error(&path, "unsupported channels"),
    };
    let pixels = emu.hle.heap.malloc(&mut emu.mem, rgba.len() as u32);
    if pixels == 0 {
        return image_error(&path, "guest memory exhausted");
    }
    let image = emu.arg(3);
    emu.mem.write_bytes(pixels, &rgba);
    emu.mem.w32(image, pixels);
    emu.mem.w32(image + 4, frame.width * 4);
    emu.mem.w32(image + 8, frame.width);
    emu.mem.w32(image + 12, frame.height);
    emu.mem.w32(image + 16, 0x01001520);
    success(emu)
}

fn image_error(path: &str, error: impl std::fmt::Display) -> Flow {
    Flow::Fault(format!("could not decode {path}: {error}"))
}

fn img_convert_data(emu: &mut Emu) -> Flow {
    let (source_format, source, destination_format, destination, count) =
        (emu.arg(0), emu.arg(1), emu.arg(2), emu.arg(3), emu.arg(4));
    if source_format != 0x01001520 || destination_format != source_format {
        return Flow::Fault(format!(
            "unsupported image conversion {source_format:#x} to {destination_format:#x}"
        ));
    }
    let data = emu.mem.slice(source, count as usize * 4).to_vec();
    emu.mem.write_bytes(destination, &data);
    success(emu)
}

#[cfg(test)]
mod tests {
    #[test]
    fn drift_countersteers_once_and_cancels_on_release() {
        let mut qnx = super::Qnx::default();
        qnx.set_steering(-1, false, 10);
        assert_eq!(qnx.steering_angle(10), -0.42);
        qnx.set_steering(-1, true, 11);
        assert_eq!(qnx.steering_angle(11), 0.90);
        qnx.set_steering(-1, true, 12);
        assert_eq!(qnx.steering_angle(12), 0.90);
        assert_eq!(qnx.steering_angle(13), -0.90);
        qnx.set_steering(1, true, 14);
        assert_eq!(qnx.steering_angle(14), -0.90);
        qnx.set_steering(0, true, 15);
        assert_eq!(qnx.steering_angle(15), 0.0);
    }

    use super::*;

    #[test]
    fn pcm_cursor_tracks_finished_fragments_across_wraparound() {
        let mut mem = Memory::new();
        let status = 0x1000;
        let mut stream = Pcm {
            play_cursor: PCM_FRAGMENTS - 1,
            fragments: VecDeque::from([25.0, 50.0, 75.0]),
            playing: true,
            ..Pcm::default()
        };

        stream.write_status(&mut mem, status, 24.0);
        assert_eq!(mem.r32(status + 32), PCM_FRAGMENTS - 1);
        stream.write_status(&mut mem, status, 50.0);
        assert_eq!(mem.r32(status + 8), 3);
        assert_eq!(mem.r32(status + 32), 1);
        assert_eq!(stream.fragments, [75.0]);

        stream.write_status(&mut mem, status, 100.0);
        assert_eq!(mem.r32(status + 8), 3);
        assert_eq!(mem.r32(status + 32), 2);
        assert!(stream.fragments.is_empty());

        stream.write_status(&mut mem, status, 200.0);
        assert_eq!(mem.r32(status + 8), 4);
    }

    #[test]
    fn keyboard_brake_releases_without_overriding_touch() {
        let mut mem = Memory::new();
        let mut qnx = Qnx::default();
        let scene = 0x1000;
        let car = 0x2000;
        mem.w32(scene + 1048, car);
        mem.w32(car + 20, 0x80);

        qnx.keyboard_brake = true;
        qnx.apply_keyboard_brake(&mut mem, scene);
        assert_eq!(mem.r32(car + 20), 0x480);

        qnx.keyboard_brake = false;
        qnx.apply_keyboard_brake(&mut mem, scene);
        assert_eq!(mem.r32(car + 20), 0x80);

        qnx.keyboard_brake = true;
        qnx.apply_keyboard_brake(&mut mem, scene);
        mem.w32(scene + 68, 2);
        qnx.keyboard_brake = false;
        qnx.apply_keyboard_brake(&mut mem, scene);
        assert_eq!(mem.r32(car + 20), 0x480);
    }
}
