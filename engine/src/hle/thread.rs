//! Guest threads, scheduled cooperatively (with instruction-count time slicing)
//! on the single host thread, plus pthread mutexes and TLS keys.

use super::{Flow, HleFn, State};
use crate::cpu::Cpu;
use crate::mem::*;
use crate::{Emu, Stop};
use std::collections::HashMap;

const MAIN_STACK: u32 = 8 << 20;
const DEFAULT_STACK: u32 = 1 << 20;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum TState {
    Ready,
    Sleeping(f64),
    WaitMutex(u32),
    WaitJoin(u32),
    Done,
}

pub struct Thread {
    pub tid: u32,
    pub ctx: Option<Cpu>,
    pub state: TState,
    pub retval: u32,
    pub errno: u32,
    pub tls: HashMap<u32, u32>,
    pub start: u32,
    stack: Option<(u32, u32)>,
}

pub struct Threads {
    pub list: Vec<Thread>,
    pub cur: usize,
    mutexes: HashMap<u32, (u32, u32)>, // addr -> (owner tid, recursion count)
    next_key: u32,
    stack_next: u32,
    free_stacks: Vec<(u32, u32)>,
    next_tid: u32,
    pub switches: u64,
}

impl Threads {
    pub fn new() -> Threads {
        Threads {
            list: Vec::new(),
            cur: 0,
            mutexes: HashMap::new(),
            next_key: 1,
            stack_next: STACK_BASE,
            free_stacks: Vec::new(),
            next_tid: 1,
            switches: 0,
        }
    }
    fn allocate_stack(&mut self, size: u32) -> Option<u32> {
        const GUARD: u32 = 0x1000;
        let span = size + GUARD;
        if let Some(index) = self.free_stacks.iter().position(|&(_, free)| free >= span) {
            let (start, free) = self.free_stacks[index];
            if free == span {
                self.free_stacks.remove(index);
            } else {
                self.free_stacks[index] = (start + span, free - span);
            }
            return Some(start);
        }
        let start = self.stack_next;
        if start + span > STACK_END - MAIN_STACK {
            return None;
        }
        self.stack_next += span;
        Some(start)
    }

    fn release_stack(&mut self, start: u32, size: u32) {
        let mut start = start;
        let mut end = start + size + 0x1000;
        self.free_stacks.retain(|&(free_start, free_size)| {
            let free_end = free_start + free_size;
            if free_end == start {
                start = free_start;
                false
            } else if free_start == end {
                end = free_end;
                false
            } else {
                true
            }
        });
        self.free_stacks.push((start, end - start));
    }

    pub fn cur_tid(&self) -> u32 {
        self.list.get(self.cur).map(|t| t.tid).unwrap_or(1)
    }
}

impl State {
    pub fn init_threads(&mut self, mem: &mut Memory) {
        let errno = self.static_alloc(4, 4);
        mem.w32(errno, 0);
        let tid = self.threads.next_tid;
        self.threads.next_tid += 1;
        self.threads.list.push(Thread {
            tid,
            ctx: None,
            state: TState::Ready,
            retval: 0,
            errno,
            tls: HashMap::new(),
            start: 0,
            stack: None,
        });
    }
}

pub fn init_main_stack(emu: &mut Emu) {
    emu.cpu.r[13] = STACK_END - 64;
    let _ = MAIN_STACK;
}

pub fn register(r: &mut HashMap<&'static str, HleFn>) {
    macro_rules! reg {
        ($($name:literal => $f:expr),* $(,)?) => { $( r.insert($name, $f); )* };
    }
    reg! {
        "pthread_create" => pthread_create, "pthread_join" => pthread_join, "pthread_exit" => pthread_exit,
        "pthread_self" => pthread_self, "pthread_kill" => ret0, "pthread_detach" => ret0,
        "pthread_mutex_init" => mutex_init, "pthread_mutex_destroy" => mutex_destroy,
        "pthread_mutex_lock" => mutex_lock, "pthread_mutex_unlock" => mutex_unlock,
        "pthread_mutex_trylock" => mutex_trylock,
        "pthread_key_create" => key_create, "pthread_key_delete" => ret0,
        "pthread_getspecific" => getspecific, "pthread_setspecific" => setspecific,
        "pthread_attr_init" => ret0, "pthread_attr_destroy" => ret0,
        "pthread_attr_setstacksize" => ret0, "pthread_attr_setdetachstate" => ret0,
        "sched_yield" => sched_yield,
    }
}

fn ret0(emu: &mut Emu) -> Flow {
    emu.ret(0);
    Flow::Ret
}

pub fn errno_addr(emu: &Emu) -> u32 {
    emu.hle.threads.list[emu.hle.threads.cur].errno
}

fn runnable(emu: &Emu, i: usize, now: f64) -> bool {
    let t = &emu.hle.threads.list[i];
    match t.state {
        TState::Ready => true,
        TState::Sleeping(until) => now >= until,
        TState::WaitMutex(a) => match emu.hle.threads.mutexes.get(&a) {
            None => true,
            Some(&(owner, _)) => owner == t.tid,
        },
        TState::WaitJoin(tid) => emu
            .hle
            .threads
            .list
            .iter()
            .find(|x| x.tid == tid)
            .map_or(true, |x| x.state == TState::Done),
        TState::Done => false,
    }
}

fn switch_to(emu: &mut Emu, i: usize) {
    let cur = emu.hle.threads.cur;
    if i == cur {
        return;
    }
    let mut next = emu.hle.threads.list[i]
        .ctx
        .take()
        .expect("thread context missing");
    std::mem::swap(&mut emu.cpu, &mut next);
    emu.hle.threads.list[cur].ctx = Some(next);
    emu.cpu.clear_exclusive();
    emu.hle.threads.cur = i;
    emu.hle.threads.switches += 1;
}

fn resume(emu: &mut Emu, i: usize) {
    switch_to(emu, i);
    emu.hle.threads.list[i].state = TState::Ready;
}

/// Execute one scheduler slice and return control to the host.
pub fn run_process(emu: &mut Emu, budget: u64) -> Result<bool, String> {
    let now = emu.plat.now_ms();
    let count = emu.hle.threads.list.len();
    let current = emu.hle.threads.cur;
    let next = (1..=count)
        .map(|i| (current + i) % count)
        .find(|&i| runnable(emu, i, now));
    let Some(next) = next else { return Ok(true) };
    resume(emu, next);
    match emu.run_slice(budget) {
        Stop::Return if next == 0 => Ok(emu.next_startup_call()),
        Stop::Return => Err("background thread returned to the host".into()),
        Stop::Budget | Stop::Blocked => Ok(true),
        Stop::Fault(fault) => Err(format!(
            "thread {}: {}\n{}",
            emu.hle.threads.cur_tid(),
            fault,
            emu.backtrace()
        )),
    }
}

pub fn exit_current(emu: &mut Emu, rv: u32) {
    let cur = emu.hle.threads.cur;
    let t = &mut emu.hle.threads.list[cur];
    t.state = TState::Done;
    t.retval = rv;
    let tid = t.tid;
    if let Some((start, size)) = t.stack.take() {
        emu.hle.threads.release_stack(start, size);
    }
    // Release any mutexes it still holds.
    emu.hle.threads.mutexes.retain(|_, v| v.0 != tid);
    let msg = format!("[thread] thread {} exited ({})", tid, rv);
    emu.log(&msg);
}

pub fn sleep_ms(emu: &mut Emu, ms: f64) -> Flow {
    emu.ret(0);
    let lr = emu.cpu.r[14];
    emu.cpu.thumb = lr & 1 != 0;
    emu.cpu.pc = lr & !1;
    if emu.hle.threads.list.len() <= 1 {
        return Flow::Jump;
    }
    let now = emu.plat.now_ms();
    let cur = emu.hle.threads.cur;
    emu.hle.threads.list[cur].state = TState::Sleeping(now + ms.max(0.0));
    Flow::Block
}

fn sched_yield(emu: &mut Emu) -> Flow {
    sleep_ms(emu, 0.0)
}

fn pthread_create(emu: &mut Emu) -> Flow {
    let (out, attr, start, arg) = (emu.arg(0), emu.arg(1), emu.arg(2), emu.arg(3));
    let mut size = DEFAULT_STACK;
    if attr != 0 {
        let s = emu.mem.r32(attr + 8);
        if s >= 64 * 1024 && s <= 16 << 20 {
            size = s;
        }
    }
    let size = (size + 0xfff) & !0xfff;
    let Some(lo) = emu.hle.threads.allocate_stack(size) else {
        emu.ret(11);
        return Flow::Ret;
    };
    let mut ctx = Cpu::new();
    ctx.r[13] = lo + size - 16;
    ctx.r[0] = arg;
    ctx.r[14] = THREAD_EXIT_MAGIC;
    ctx.thumb = start & 1 != 0;
    ctx.pc = start & !1;
    let errno = emu.hle.static_alloc(4, 4);
    let tid = emu.hle.threads.next_tid;
    emu.hle.threads.next_tid += 1;
    emu.hle.threads.list.push(Thread {
        tid,
        ctx: Some(ctx),
        state: TState::Ready,
        retval: 0,
        errno,
        tls: HashMap::new(),
        start,
        stack: Some((lo, size)),
    });
    if out != 0 {
        emu.mem.w32(out, tid);
    }
    let msg = format!(
        "[thread] created thread {} at {} (arg {:08x})",
        tid,
        emu.symbolize(start),
        arg
    );
    emu.log(&msg);
    emu.ret(0);
    Flow::Ret
}

fn pthread_join(emu: &mut Emu) -> Flow {
    let (tid, out) = (emu.arg(0), emu.arg(1));
    let t = match emu.hle.threads.list.iter().find(|t| t.tid == tid) {
        Some(t) => (t.state, t.retval),
        None => {
            emu.ret(3);
            return Flow::Ret;
        }
    };
    if t.0 == TState::Done {
        if out != 0 {
            emu.mem.w32(out, t.1);
        }
        emu.ret(0);
        return Flow::Ret;
    }
    let cur = emu.hle.threads.cur;
    emu.hle.threads.list[cur].state = TState::WaitJoin(tid);
    Flow::Block
}

fn pthread_exit(emu: &mut Emu) -> Flow {
    let rv = emu.arg(0);
    if emu.hle.threads.cur == 0 {
        return Flow::Fault("pthread_exit on main thread".into());
    }
    exit_current(emu, rv);
    Flow::Block
}

fn pthread_self(emu: &mut Emu) -> Flow {
    let t = emu.hle.threads.cur_tid();
    emu.ret(t);
    Flow::Ret
}

fn mutex_init(emu: &mut Emu) -> Flow {
    let (m, attr) = (emu.arg(0), emu.arg(1));
    let ty = if attr != 0 { emu.mem.r32(attr) } else { 0 };
    emu.mem.w32(
        m,
        match ty {
            1 => 0x4000,
            2 => 0x8000,
            _ => 0,
        },
    );
    emu.hle.threads.mutexes.remove(&m);
    emu.ret(0);
    Flow::Ret
}
fn mutex_destroy(emu: &mut Emu) -> Flow {
    let m = emu.arg(0);
    emu.hle.threads.mutexes.remove(&m);
    emu.ret(0);
    Flow::Ret
}
fn try_lock(emu: &mut Emu, m: u32) -> bool {
    let tid = emu.hle.threads.cur_tid();
    match emu.hle.threads.mutexes.get_mut(&m) {
        None => {
            emu.hle.threads.mutexes.insert(m, (tid, 1));
            true
        }
        Some(e) if e.0 == tid => {
            e.1 += 1;
            true
        }
        Some(_) => false,
    }
}
fn mutex_lock(emu: &mut Emu) -> Flow {
    let m = emu.arg(0);
    if try_lock(emu, m) {
        emu.ret(0);
        return Flow::Ret;
    }
    let cur = emu.hle.threads.cur;
    emu.hle.threads.list[cur].state = TState::WaitMutex(m);
    Flow::Block
}
fn mutex_trylock(emu: &mut Emu) -> Flow {
    let m = emu.arg(0);
    let ok = try_lock(emu, m);
    emu.ret(if ok { 0 } else { 16 });
    Flow::Ret
}
fn mutex_unlock(emu: &mut Emu) -> Flow {
    let m = emu.arg(0);
    let tid = emu.hle.threads.cur_tid();
    let mut release = false;
    if let Some(e) = emu.hle.threads.mutexes.get_mut(&m) {
        if e.0 == tid {
            e.1 -= 1;
            release = e.1 == 0;
        }
    }
    if release {
        emu.hle.threads.mutexes.remove(&m);
    }
    emu.ret(0);
    Flow::Ret
}

fn key_create(emu: &mut Emu) -> Flow {
    let out = emu.arg(0);
    let k = emu.hle.threads.next_key;
    emu.hle.threads.next_key += 1;
    emu.mem.w32(out, k);
    emu.ret(0);
    Flow::Ret
}
fn getspecific(emu: &mut Emu) -> Flow {
    let k = emu.arg(0);
    let cur = emu.hle.threads.cur;
    let v = emu.hle.threads.list[cur].tls.get(&k).copied().unwrap_or(0);
    emu.ret(v);
    Flow::Ret
}
fn setspecific(emu: &mut Emu) -> Flow {
    let (k, v) = (emu.arg(0), emu.arg(1));
    let cur = emu.hle.threads.cur;
    emu.hle.threads.list[cur].tls.insert(k, v);
    emu.ret(0);
    Flow::Ret
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reuses_and_coalesces_exited_thread_stacks() {
        let mut threads = Threads::new();
        for _ in 0..100 {
            let address = threads.allocate_stack(DEFAULT_STACK).unwrap();
            assert_eq!(address, STACK_BASE);
            threads.release_stack(address, DEFAULT_STACK);
        }

        let first = threads.allocate_stack(DEFAULT_STACK).unwrap();
        let second = threads.allocate_stack(DEFAULT_STACK).unwrap();
        threads.release_stack(second, DEFAULT_STACK);
        threads.release_stack(first, DEFAULT_STACK);
        assert_eq!(threads.allocate_stack(2 * DEFAULT_STACK), Some(first));
    }
}
