use nfs_runtime::{mem::Memory, platform::Platform, Emu};
use std::{
    fs,
    io::{Read, Seek, SeekFrom},
    path::PathBuf,
    time::{Instant, SystemTime, UNIX_EPOCH},
};

struct Host {
    root: PathBuf,
    start: Instant,
    saves: std::collections::HashMap<String, Vec<u8>>,
    completed_media: std::rc::Rc<std::cell::Cell<Option<u32>>>,
    next_texture: u32,
}

impl Platform for Host {
    fn log(&mut self, message: &str) {
        eprintln!("{message}");
    }
    fn now_ms(&mut self) -> f64 {
        self.start.elapsed().as_secs_f64() * 1000.0
    }
    fn wall_time(&mut self) -> f64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs_f64()
    }
    fn file_size(&mut self, path: &str) -> Option<u64> {
        Some(fs::metadata(self.root.join(path)).ok()?.len())
    }
    fn file_read(&mut self, path: &str, offset: u64, dst: &mut [u8]) -> usize {
        let Ok(mut file) = fs::File::open(self.root.join(path)) else {
            return 0;
        };
        if file.seek(SeekFrom::Start(offset)).is_err() {
            return 0;
        }
        file.read(dst).unwrap_or(0)
    }
    fn save_load(&mut self, path: &str) -> Option<Vec<u8>> {
        self.saves.get(path).cloned()
    }
    fn save_store(&mut self, path: &str, data: &[u8]) {
        self.saves.insert(path.to_string(), data.to_vec());
    }
    fn save_delete(&mut self, path: &str) {
        self.saves.remove(path);
    }
    fn media(&mut self, event: &str, context: u32, data: &str) {
        if event == "play" {
            eprintln!("[media] {data}");
            self.completed_media.set(Some(context));
        }
    }
    fn graphics(&mut self, memory: &mut Memory, name: &str, args: &[u32; 9]) -> u32 {
        if name == "glGenTextures" {
            for id in 0..args[0] {
                self.next_texture += 1;
                memory.w32(args[1] + id * 4, self.next_texture);
            }
        }
        0
    }
}

fn main() -> Result<(), String> {
    let mut args = std::env::args().skip(1);
    let root = PathBuf::from(
        args.next()
            .ok_or("usage: probe <extracted native directory> [slices]")?,
    );
    let slices = args
        .next()
        .map(|arg| arg.parse::<usize>())
        .transpose()
        .map_err(|err| err.to_string())?
        .unwrap_or(300);
    let binary = fs::read(root.join("needforspeed09_richmond")).map_err(|err| err.to_string())?;
    let completed_media = std::rc::Rc::new(std::cell::Cell::new(None));
    let host = Host {
        root,
        start: Instant::now(),
        saves: Default::default(),
        completed_media: completed_media.clone(),
        next_texture: 0,
    };
    let mut emu = Emu::new(&binary, Box::new(host))?;
    emu.hle.vfs.log_opens = true;
    for _ in 0..slices {
        let before = emu.icount;
        if !emu.step(100_000)? {
            break;
        }
        if let Some(context) = completed_media.take() {
            nfs_runtime::hle::qnx::media_finished(&mut emu, context);
        }
        if before == emu.icount {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        if emu.frames() >= 2400 {
            break;
        }
    }
    eprintln!(
        "Executed {} instructions, {} graphics calls, {} swaps",
        emu.icount,
        emu.graphics_calls(),
        emu.frames()
    );
    eprintln!("{}", emu.backtrace());
    Ok(())
}
