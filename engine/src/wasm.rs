use crate::{mem::Memory, platform::Platform, Emu};
use std::cell::RefCell;

#[link(wasm_import_module = "env")]
extern "C" {
    fn host_log(ptr: *const u8, len: usize);
    fn host_now() -> f64;
    fn host_wall() -> f64;
    fn host_file_size(ptr: *const u8, len: usize) -> f64;
    fn host_file_read(ptr: *const u8, len: usize, offset: f64, dst: *mut u8, size: usize) -> usize;
    fn host_save_size(ptr: *const u8, len: usize) -> i32;
    fn host_save_read(ptr: *const u8, len: usize, dst: *mut u8);
    fn host_save_store(ptr: *const u8, len: usize, data: *const u8, size: usize);
    fn host_save_delete(ptr: *const u8, len: usize);
    fn host_media(
        event: *const u8,
        event_len: usize,
        context: u32,
        value: *const u8,
        value_len: usize,
    );
    fn host_pcm(stream: u32, rate: u32, channels: u32, gain: f32, data: *const u8, size: usize);
    fn host_graphics(name: *const u8, len: usize, args: *const u32, base: *const u8) -> u32;
}

struct Browser;

impl Platform for Browser {
    fn log(&mut self, message: &str) {
        unsafe { host_log(message.as_ptr(), message.len()) }
    }

    fn now_ms(&mut self) -> f64 {
        unsafe { host_now() }
    }

    fn wall_time(&mut self) -> f64 {
        unsafe { host_wall() }
    }

    fn file_size(&mut self, path: &str) -> Option<u64> {
        let size = unsafe { host_file_size(path.as_ptr(), path.len()) };
        (size >= 0.0).then_some(size as u64)
    }

    fn file_read(&mut self, path: &str, offset: u64, dst: &mut [u8]) -> usize {
        unsafe {
            host_file_read(
                path.as_ptr(),
                path.len(),
                offset as f64,
                dst.as_mut_ptr(),
                dst.len(),
            )
        }
    }

    fn save_load(&mut self, path: &str) -> Option<Vec<u8>> {
        let length = unsafe { host_save_size(path.as_ptr(), path.len()) };
        if length < 0 {
            return None;
        }
        let mut data = vec![0; length as usize];
        unsafe { host_save_read(path.as_ptr(), path.len(), data.as_mut_ptr()) };
        Some(data)
    }

    fn save_store(&mut self, path: &str, data: &[u8]) {
        unsafe { host_save_store(path.as_ptr(), path.len(), data.as_ptr(), data.len()) }
    }

    fn save_delete(&mut self, path: &str) {
        unsafe { host_save_delete(path.as_ptr(), path.len()) }
    }

    fn pcm(&mut self, stream: u32, rate: u32, channels: u32, gain: f32, samples: &[u8]) {
        unsafe {
            host_pcm(
                stream,
                rate,
                channels,
                gain,
                samples.as_ptr(),
                samples.len(),
            )
        };
    }

    fn media(&mut self, event: &str, context: u32, value: &str) {
        unsafe {
            host_media(
                event.as_ptr(),
                event.len(),
                context,
                value.as_ptr(),
                value.len(),
            )
        }
    }

    fn graphics(&mut self, memory: &mut Memory, name: &str, args: &[u32; 9]) -> u32 {
        unsafe { host_graphics(name.as_ptr(), name.len(), args.as_ptr(), memory.host_ptr()) }
    }
}

thread_local! {
    static ENGINE: RefCell<Option<Emu>> = const { RefCell::new(None) };
    static BINARY: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

#[no_mangle]
pub extern "C" fn nfs_binary_buffer(size: usize) -> *mut u8 {
    BINARY.with_borrow_mut(|binary| {
        binary.resize(size, 0);
        binary.as_mut_ptr()
    })
}

#[no_mangle]
pub extern "C" fn nfs_start() -> i32 {
    let binary = BINARY.with_borrow_mut(std::mem::take);
    match Emu::new(&binary, Box::new(Browser)) {
        Ok(engine) => {
            ENGINE.set(Some(engine));
            0
        }
        Err(error) => {
            Browser.log(&error);
            -1
        }
    }
}

#[no_mangle]
pub extern "C" fn nfs_step(budget: u32) -> i32 {
    ENGINE.with_borrow_mut(|slot| {
        let Some(engine) = slot else { return -1 };
        match engine.step(u64::from(budget)) {
            Ok(running) => i32::from(running),
            Err(error) => {
                engine.log(&error);
                *slot = None;
                -1
            }
        }
    })
}

#[no_mangle]
pub extern "C" fn nfs_frames() -> u32 {
    ENGINE.with_borrow(|slot| slot.as_ref().map_or(0, |engine| engine.frames() as u32))
}

#[no_mangle]
pub extern "C" fn nfs_race_active() -> bool {
    ENGINE.with_borrow(|slot| {
        slot.as_ref().is_some_and(|engine| {
            engine
                .hle
                .qnx
                .race_update_frame
                .is_some_and(|frame| engine.frames() - frame <= 2)
        })
    })
}

#[no_mangle]
pub extern "C" fn nfs_instructions() -> f64 {
    ENGINE.with_borrow(|slot| slot.as_ref().map_or(0.0, |engine| engine.icount as f64))
}

#[no_mangle]
pub extern "C" fn nfs_touch(phase: u32, id: u32, x: u32, y: u32) {
    ENGINE.with_borrow_mut(|slot| {
        if let Some(engine) = slot {
            engine.hle.qnx.push_touch(phase, id, x, y);
        }
    });
}

#[no_mangle]
pub extern "C" fn nfs_driving_input(direction: i32, heavy_tilt: u32, brake: u32) {
    ENGINE.with_borrow_mut(|slot| {
        if let Some(engine) = slot {
            let tilt = if heavy_tilt != 0 { 0.90 } else { 0.42 };
            engine.hle.qnx.steering_angle = f64::from(direction.clamp(-1, 1)) * tilt;
            engine.hle.qnx.keyboard_brake = brake != 0;
        }
    });
}

#[no_mangle]
pub extern "C" fn nfs_race_shortcut(pause: u32) {
    ENGINE.with_borrow_mut(|slot| {
        if let Some(engine) = slot {
            if pause != 0 {
                engine.hle.qnx.pause_requested = true;
            } else {
                engine.hle.qnx.nitro_requested = true;
            }
        }
    });
}

#[no_mangle]
pub extern "C" fn nfs_media_finished(context: u32) {
    ENGINE.with_borrow_mut(|slot| {
        if let Some(engine) = slot {
            crate::hle::qnx::media_finished(engine, context);
        }
    });
}
