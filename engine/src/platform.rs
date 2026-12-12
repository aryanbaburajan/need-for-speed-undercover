use crate::mem::Memory;

pub trait Platform {
    fn log(&mut self, message: &str);
    fn now_ms(&mut self) -> f64;
    fn wall_time(&mut self) -> f64;
    fn file_size(&mut self, path: &str) -> Option<u64>;
    fn file_read(&mut self, path: &str, offset: u64, dst: &mut [u8]) -> usize;
    fn save_load(&mut self, path: &str) -> Option<Vec<u8>>;
    fn save_store(&mut self, path: &str, data: &[u8]);
    fn save_delete(&mut self, path: &str);
    fn media(&mut self, _event: &str, _context: u32, _value: &str) {}
    fn pcm(&mut self, _stream: u32, _rate: u32, _channels: u32, _gain: f32, _samples: &[u8]) {}
    fn graphics(&mut self, _memory: &mut Memory, _name: &str, _args: &[u32; 9]) -> u32 {
        0
    }
}
