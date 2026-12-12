//! ARMv7 execution and high-level QNX emulation for the local PlayBook build.

pub mod cpu;
pub mod hle;
pub mod loader;
pub mod mem;
pub mod platform;
#[cfg(target_arch = "wasm32")]
mod wasm;

use cpu::{BlockCache, Cpu};
use loader::LoadedLib;
use mem::*;
use platform::Platform;

pub enum Stop {
    /// The outermost guest call returned to the host.
    Return,
    /// Instruction budget exhausted.
    Budget,
    /// Current thread blocked (mutex, join, sleep) or exited.
    Blocked,
    Fault(String),
}

pub struct Emu {
    pub cpu: Cpu,
    pub mem: Memory,
    pub cache: BlockCache,
    pub lib: LoadedLib,
    pub hle: hle::State,
    pub plat: Box<dyn Platform>,
    pub icount: u64,
    pub trace: bool,
    constructors: std::collections::VecDeque<u32>,
    graphics_calls: u64,
    frames: u64,
}

impl Emu {
    pub fn new(binary: &[u8], plat: Box<dyn Platform>) -> Result<Self, String> {
        let mut mem = Memory::new();
        let mut hle = hle::State::new(&mut mem);
        let lib = loader::load_elf(&mut mem, binary, 0, &mut |name, is_func| {
            hle.resolve_import(name, is_func)
        })?;
        let main = *lib.exports.get("main").ok_or("missing main")?;
        let mut constructors = std::collections::VecDeque::from(lib.init_array.clone());
        constructors.push_back(main);
        let cache = BlockCache::new(lib.text_start, lib.text_end);
        hle.init_threads(&mut mem);
        let mut emu = Self {
            cpu: Cpu::new(),
            mem,
            lib,
            hle,
            plat,
            cache,
            icount: 0,
            trace: false,
            constructors,
            graphics_calls: 0,
            frames: 0,
        };
        hle::thread::init_main_stack(&mut emu);
        hle::stdio::bind_qnx_streams(&mut emu);
        emu.next_startup_call();
        Ok(emu)
    }

    fn next_startup_call(&mut self) -> bool {
        let Some(func) = self.constructors.pop_front() else {
            return false;
        };
        if self.constructors.is_empty() {
            let name = self.hle.static_alloc(32, 4);
            self.mem.write_bytes(name, b"needforspeed09_richmond\0");
            let argv = self.hle.static_alloc(8, 4);
            self.mem.w32(argv, name);
            self.setup_call(func, &[1, argv, argv + 4], RETURN_MAGIC);
        } else {
            self.setup_call(func, &[], RETURN_MAGIC);
        }
        true
    }

    pub fn step(&mut self, budget: u64) -> Result<bool, String> {
        hle::thread::run_process(self, budget)
    }

    pub fn frames(&self) -> u64 {
        self.frames
    }

    pub fn graphics_calls(&self) -> u64 {
        self.graphics_calls
    }

    pub fn log(&mut self, msg: &str) {
        self.plat.log(msg);
    }

    pub fn symbolize(&self, addr: u32) -> String {
        if addr >= THUNK_BASE && addr < THUNK_END {
            return format!("<hle:{}>", self.hle.thunk_name((addr - THUNK_BASE) / 4));
        }
        match self.lib.symbolize(addr) {
            Some((n, off)) => format!("{}+0x{:x}", n, off),
            None => format!("0x{:08x}", addr),
        }
    }

    // ---- argument helpers for HLE functions ----
    #[inline]
    pub fn arg(&self, i: usize) -> u32 {
        if i < 4 {
            self.cpu.r[i]
        } else {
            self.mem
                .r32(self.cpu.r[13].wrapping_add(4 * (i as u32 - 4)))
        }
    }
    pub fn arg_f32(&self, i: usize) -> f32 {
        f32::from_bits(self.arg(i))
    }
    /// 64-bit argument starting at word `i` (must be even-aligned by caller).
    pub fn arg64(&self, i: usize) -> u64 {
        self.arg(i) as u64 | (self.arg(i + 1) as u64) << 32
    }
    pub fn arg_f64(&self, i: usize) -> f64 {
        f64::from_bits(self.arg64(i))
    }
    pub fn ret(&mut self, v: u32) {
        self.cpu.r[0] = v;
    }
    pub fn ret64(&mut self, v: u64) {
        self.cpu.r[0] = v as u32;
        self.cpu.r[1] = (v >> 32) as u32;
    }
    pub fn ret_f32(&mut self, v: f32) {
        self.cpu.r[0] = v.to_bits();
    }
    pub fn ret_f64(&mut self, v: f64) {
        self.ret64(v.to_bits());
    }

    /// Run the current thread for up to `budget` instructions.
    pub fn run_slice(&mut self, budget: u64) -> Stop {
        let start = self.icount;
        loop {
            let pc = self.cpu.pc;
            if pc == 0x1bb12c {
                // SceneGame::update, including the original pause menu.
                hle::qnx::apply_race_shortcuts(self, self.cpu.r[0]);
            }
            // SceneGame::updateCarMovement in the supported PlayBook build.
            if pc == 0x1b9f58 {
                self.hle
                    .qnx
                    .apply_keyboard_brake(&mut self.mem, self.cpu.r[0]);
            }
            if pc >= THUNK_BASE && pc < 0x0002_0000 {
                if pc == RETURN_MAGIC {
                    return Stop::Return;
                }
                if pc == THREAD_EXIT_MAGIC {
                    let rv = self.cpu.r[0];
                    hle::thread::exit_current(self, rv);
                    return Stop::Blocked;
                }
                self.icount += 1;
                let idx = (pc - THUNK_BASE) / 4;
                match hle::dispatch(self, idx) {
                    hle::Flow::Ret => {
                        let lr = self.cpu.r[14];
                        self.cpu.thumb = lr & 1 != 0;
                        self.cpu.pc = lr & !1;
                    }
                    hle::Flow::Jump => {}
                    hle::Flow::Block => return Stop::Blocked,
                    hle::Flow::Fault(f) => return Stop::Fault(f),
                }
                if self.icount - start >= budget {
                    return Stop::Budget;
                }
                continue;
            }
            if self.trace {
                let s = self.symbolize(pc);
                self.plat.log(&format!(
                    "[trace] {:08x} {} r0={:08x} r1={:08x} r2={:08x} r3={:08x} sp={:08x} lr={:08x}",
                    pc,
                    s,
                    self.cpu.r[0],
                    self.cpu.r[1],
                    self.cpu.r[2],
                    self.cpu.r[3],
                    self.cpu.r[13],
                    self.cpu.r[14]
                ));
            }
            let blk = self.cache.get(&self.mem, pc, self.cpu.thumb);
            let next = self.cpu.exec_block(&mut self.mem, blk);
            self.icount += blk.insts.len() as u64;
            self.cpu.pc = next;
            if let Some(f) = self.cpu.fault.take() {
                let s = self.symbolize(next);
                return Stop::Fault(format!("{} at {:08x} ({})", f, next, s));
            }
            if self.icount - start >= budget {
                return Stop::Budget;
            }
        }
    }

    /// Set up the current CPU context to call `func` with `args`, returning to `ret`.
    pub fn setup_call(&mut self, func: u32, args: &[u32], ret: u32) {
        let nstack = args.len().saturating_sub(4) as u32;
        let mut sp = self.cpu.r[13];
        sp = (sp - nstack * 4) & !7;
        for (i, &a) in args.iter().enumerate() {
            if i < 4 {
                self.cpu.r[i] = a;
            } else {
                self.mem.w32(sp + 4 * (i as u32 - 4), a);
            }
        }
        self.cpu.r[13] = sp;
        self.cpu.r[14] = ret;
        self.cpu.thumb = func & 1 != 0;
        self.cpu.pc = func & !1;
    }

    /// Call a guest function from inside an HLE handler, on the current thread,
    /// without scheduling other threads. Returns r0 (and r1 in .1).
    pub fn call_nested(&mut self, func: u32, args: &[u32]) -> (u32, u32) {
        let saved = self.cpu.clone();
        self.setup_call(func, args, RETURN_MAGIC);
        loop {
            match self.run_slice(u64::MAX) {
                Stop::Return => break,
                Stop::Budget => {}
                Stop::Blocked => {
                    // Cannot switch threads inside a nested call; retry.
                    let _ = 0;
                }
                Stop::Fault(f) => {
                    let msg = format!("fault in nested call to {}: {}", self.symbolize(func), f);
                    self.log(&msg);
                    break;
                }
            }
        }
        let r = (self.cpu.r[0], self.cpu.r[1]);
        let fault = self.cpu.fault.take();
        self.cpu = saved;
        self.cpu.fault = fault;
        r
    }

    pub fn backtrace(&self) -> String {
        let mut s = format!(
            "pc={:08x} {} lr={:08x} {}\n",
            self.cpu.pc,
            self.symbolize(self.cpu.pc),
            self.cpu.r[14],
            self.symbolize(self.cpu.r[14])
        );
        for i in 0..16 {
            s += &format!("r{}={:08x} ", i, self.cpu.r[i]);
        }
        s += "\nstack scan:";
        let sp = self.cpu.r[13];
        let mut n = 0;
        for i in 0..512 {
            let v = self.mem.r32(sp + i * 4);
            if v >= self.lib.text_start && v < self.lib.text_end {
                s += &format!("\n  [sp+{:x}] {:08x} {}", i * 4, v, self.symbolize(v));
                n += 1;
                if n > 24 {
                    break;
                }
            }
        }
        s
    }
}
