//! The save file handed to mGBA: our own `VFile` backed by a heap buffer,
//! persisted through the frontend's [`Battery`] (which does the atomic file
//! writes, see `crate::saves`).
//!
//! mGBA never touches the disk for saves. It maps our buffer, lets the game
//! write through the pointer, and ~15 frames after the last write calls
//! `sync` (`GBASavedataClean`), then writes the RTC trailer if the cart has
//! one. We hand the bytes to the battery on `sync`, on any write past the
//! chip data (the trailer) and on `close`.
//!
//! Ownership: [`SaveFile::into_vfile`] gives mGBA a `Box::into_raw` pointer;
//! mGBA keeps it as `savedata.realVf` and calls `close` exactly once (in
//! `GBAUnloadROM`, or when another save replaces it). `close` turns it back
//! into a `Box` and drops it; nothing else frees it. Masking (loading a save
//! state without its savedata) swaps in a memory VFile of mGBA's and keeps
//! ours open, unmapped, until unmask.
//!
//! The buffer has a fixed capacity (at least 128 KiB + 256, the largest chip
//! plus a trailer) so a mapped pointer never moves. mGBA only grows the file
//! while unmapped (flash 64K→128K, EEPROM 512B→8K); growth past capacity
//! while mapped fails rather than invalidating the pointer.
//!
//! Every callback catches panics and returns a failure value instead of
//! unwinding into C.

use std::ffi::{c_char, c_int, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr;
use std::rc::Rc;

use mgba_sys as m;

use super::clib;

use crate::saves::Battery;

/// Capacity floor: 128 KiB flash plus room for mGBA's 16-byte RTC trailer
/// (written at `size & !0xFF`).
const MIN_CAPACITY: usize = 0x2_0000 + 0x100;

#[cfg(test)]
thread_local! {
    /// SaveFiles alive on this thread (tests check close frees exactly once).
    pub static LIVE: std::cell::Cell<isize> = const { std::cell::Cell::new(0) };
}

/// mGBA's `struct VFile` followed by our state. `#[repr(C)]` with `d`
/// first, so the `*mut VFile` mGBA hands back is a `*mut SaveFile`.
#[repr(C)]
pub struct SaveFile {
    d: m::VFile,
    /// `cap` bytes from `Box<[u8]>::into_raw`. Raw, so pointers mGBA holds
    /// into it never conflict with a Rust reference.
    buf: *mut u8,
    cap: usize,
    /// Logical file length (what `size` reports); bytes past it are 0xFF.
    len: usize,
    pos: usize,
    /// Size of the live mapping, if mapped.
    mapped: Option<usize>,
    /// Size of the last mapping: the chip. Writes at or past it are the RTC
    /// trailer, which mGBA writes after `sync`, so they persist at once.
    chip: usize,
    /// Where the bytes go (shared with the core, for status).
    battery: Rc<Battery>,
}

fn alloc(cap: usize) -> *mut u8 {
    Box::into_raw(vec![0xFFu8; cap].into_boxed_slice()).cast()
}

/// # Safety
/// `buf` came from `alloc(cap)` and is freed once.
unsafe fn free(buf: *mut u8, cap: usize) {
    // SAFETY: per the contract, this is the boxed slice `alloc` leaked.
    drop(unsafe { Box::from_raw(ptr::slice_from_raw_parts_mut(buf, cap)) });
}

impl SaveFile {
    /// A save file starting with what `battery` holds (empty if nothing
    /// yet). Nothing is written until the game saves.
    pub fn new(battery: Rc<Battery>) -> Box<SaveFile> {
        let disk = battery.stored();
        let len = disk.as_ref().map_or(0, Vec::len);
        let cap = len.max(MIN_CAPACITY).next_multiple_of(0x100);
        let buf = alloc(cap);
        if let Some(d) = &disk {
            // SAFETY: `buf` has `cap >= len` bytes.
            unsafe { ptr::copy_nonoverlapping(d.as_ptr(), buf, len) };
        }
        #[cfg(test)]
        LIVE.with(|l| l.set(l.get() + 1));
        Box::new(SaveFile {
            d: m::VFile {
                close: Some(vf_close),
                seek: Some(vf_seek),
                read: Some(vf_read),
                readline: Some(vf_readline),
                write: Some(vf_write),
                map: Some(vf_map),
                unmap: Some(vf_unmap),
                truncate: Some(vf_truncate),
                size: Some(vf_size),
                sync: Some(vf_sync),
            },
            buf,
            cap,
            len,
            pos: 0,
            mapped: None,
            chip: usize::MAX,
            battery,
        })
    }

    /// Hand ownership to mGBA. Only `close` may free it.
    pub fn into_vfile(self: Box<Self>) -> *mut m::VFile {
        Box::into_raw(self).cast()
    }

    fn data(&self) -> &[u8] {
        // SAFETY: `len <= cap`; only read here, between C calls.
        unsafe { std::slice::from_raw_parts(self.buf, self.len) }
    }

    /// Make room for `need` bytes. Moves the buffer, so only while
    /// unmapped.
    fn reserve(&mut self, need: usize) -> bool {
        if need <= self.cap {
            return true;
        }
        if self.mapped.is_some() {
            self.fail(format!(
                "save file grew to {need} bytes while mapped (capacity {})",
                self.cap
            ));
            return false;
        }
        let cap = need.next_multiple_of(0x1000);
        let new = alloc(cap);
        // SAFETY: both buffers are at least `len` long; the old one is
        // unmapped, so no C pointer into it survives.
        unsafe {
            ptr::copy_nonoverlapping(self.buf, new, self.len);
            free(self.buf, self.cap);
        }
        (self.buf, self.cap) = (new, cap);
        true
    }

    /// Set the length; new bytes are 0xFF (erased), dropped bytes are reset
    /// to 0xFF so a later growth exposes 0xFF too.
    fn set_len(&mut self, len: usize) -> bool {
        if !self.reserve(len) {
            return false;
        }
        let (lo, hi) = (self.len.min(len), self.len.max(len));
        // SAFETY: `hi <= cap`.
        unsafe { ptr::write_bytes(self.buf.add(lo), 0xFF, hi - lo) };
        self.len = len;
        true
    }

    fn fail(&self, msg: String) {
        self.battery.fail(msg);
    }

    /// Hand the current contents to the battery (which writes only if they
    /// changed). An all-0xFF chip is blank, not a save: no file is created
    /// for it.
    fn persist(&mut self) -> bool {
        let data = self.data();
        if !self.battery.exists() && data.iter().all(|&b| b == 0xFF) {
            return true;
        }
        self.battery.persist(data)
    }
}

impl Drop for SaveFile {
    fn drop(&mut self) {
        #[cfg(test)]
        LIVE.with(|l| l.set(l.get() - 1));
        if self.mapped.is_some() {
            // mGBA closes after unmapping; if it ever didn't, something may
            // still write through the pointer. Leak rather than risk a
            // use-after-free.
            self.fail("save file closed while mapped; leaking its buffer".into());
            return;
        }
        // SAFETY: allocated by `alloc(cap)`; dropped once (we're in Drop).
        unsafe { free(self.buf, self.cap) };
    }
}

/// Run a callback body on our `SaveFile`, mapping a panic to `fallback`.
///
/// # Safety
/// `vf` is a live pointer from [`SaveFile::into_vfile`].
unsafe fn with<T>(vf: *mut m::VFile, fallback: T, f: impl FnOnce(&mut SaveFile) -> T) -> T {
    // SAFETY: per the contract; mGBA is single-threaded and doesn't reenter.
    let sf = unsafe { &mut *vf.cast::<SaveFile>() };
    catch_unwind(AssertUnwindSafe(|| f(sf))).unwrap_or(fallback)
}

unsafe extern "C" fn vf_close(vf: *mut m::VFile) -> bool {
    catch_unwind(|| {
        // SAFETY: mGBA calls close once, on the pointer we gave it; this is
        // the only place the Box is reclaimed.
        let mut sf = unsafe { Box::from_raw(vf.cast::<SaveFile>()) };
        sf.persist()
        // Dropped here: frees the buffer.
    })
    .unwrap_or(false)
}

unsafe extern "C" fn vf_seek(vf: *mut m::VFile, offset: m::off_t, whence: c_int) -> m::off_t {
    // SAFETY: forwarded contract.
    unsafe {
        with(vf, -1, |sf| {
            let base = match whence {
                clib::SEEK_SET => 0,
                clib::SEEK_CUR => sf.pos as i64,
                clib::SEEK_END => sf.len as i64,
                _ => return -1,
            };
            match base.checked_add(offset) {
                Some(p) if p >= 0 => {
                    sf.pos = p as usize;
                    p
                }
                _ => -1,
            }
        })
    }
}

unsafe extern "C" fn vf_read(vf: *mut m::VFile, buffer: *mut c_void, size: usize) -> isize {
    // SAFETY: forwarded contract; mGBA's buffer holds `size` bytes.
    unsafe {
        with(vf, -1, |sf| {
            let n = size.min(sf.len.saturating_sub(sf.pos));
            ptr::copy_nonoverlapping(sf.buf.add(sf.pos), buffer.cast::<u8>(), n);
            sf.pos += n;
            n as isize
        })
    }
}

unsafe extern "C" fn vf_readline(vf: *mut m::VFile, buffer: *mut c_char, size: usize) -> isize {
    // SAFETY: mGBA's generic readline, on top of our read.
    catch_unwind(|| unsafe { m::VFileReadline(vf, buffer, size) }).unwrap_or(-1)
}

unsafe extern "C" fn vf_write(vf: *mut m::VFile, buffer: *const c_void, size: usize) -> isize {
    // SAFETY: forwarded contract; mGBA's buffer holds `size` bytes.
    unsafe {
        with(vf, -1, |sf| {
            let Some(end) = sf.pos.checked_add(size) else {
                return -1;
            };
            // Writing past the end extends the file (a gap reads as 0xFF).
            if end > sf.len && !sf.set_len(end) {
                return -1;
            }
            ptr::copy(buffer.cast::<u8>(), sf.buf.add(sf.pos), size);
            let start = sf.pos;
            sf.pos = end;
            // The RTC trailer: mGBA writes it right after `sync`.
            if start >= sf.chip {
                sf.persist();
            }
            size as isize
        })
    }
}

unsafe extern "C" fn vf_map(vf: *mut m::VFile, size: usize, _flags: c_int) -> *mut c_void {
    // SAFETY: forwarded contract.
    unsafe {
        with(vf, ptr::null_mut(), |sf| {
            // mGBA truncates first; extend anyway rather than hand out a
            // pointer past the data.
            if size > sf.len && !sf.set_len(size) {
                return ptr::null_mut();
            }
            sf.mapped = Some(size);
            sf.chip = size;
            sf.buf.cast()
        })
    }
}

unsafe extern "C" fn vf_unmap(vf: *mut m::VFile, _memory: *mut c_void, _size: usize) {
    // SAFETY: forwarded contract.
    unsafe { with(vf, (), |sf| sf.mapped = None) }
}

unsafe extern "C" fn vf_truncate(vf: *mut m::VFile, size: usize) {
    // SAFETY: forwarded contract.
    unsafe {
        with(vf, (), |sf| {
            if sf.mapped.is_some_and(|m| size < m) {
                sf.fail(format!("save file truncated to {size} bytes while mapped"));
                return;
            }
            sf.set_len(size);
        })
    }
}

unsafe extern "C" fn vf_size(vf: *mut m::VFile) -> isize {
    // SAFETY: forwarded contract.
    unsafe { with(vf, -1, |sf| sf.len as isize) }
}

unsafe extern "C" fn vf_sync(vf: *mut m::VFile, _buffer: *mut c_void, _size: usize) -> bool {
    // `buffer` is our own mapping; persist everything, trailer included.
    // SAFETY: forwarded contract.
    unsafe { with(vf, false, SaveFile::persist) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::saves::FileStore;
    use crate::saves::file::FAIL_BEFORE_RENAME;
    use std::cell::Cell;
    use std::fs;
    use std::path::{Path, PathBuf};

    /// Calls through the VFile function pointers, like mGBA does.
    struct Vf(*mut m::VFile);

    impl Vf {
        /// A VFile on a battery stored at `path`, which holds `disk`.
        fn new(path: &Path, disk: Option<Vec<u8>>) -> (Vf, Rc<Battery>) {
            if let Some(d) = disk {
                fs::write(path, d).unwrap();
            }
            let battery = Rc::new(Battery::open(FileStore::new(path)).unwrap());
            (Vf(SaveFile::new(battery.clone()).into_vfile()), battery)
        }
        fn d(&self) -> &m::VFile {
            unsafe { &*self.0 }
        }
        fn size(&self) -> isize {
            unsafe { self.d().size.unwrap()(self.0) }
        }
        fn seek(&self, off: i64, whence: c_int) -> i64 {
            unsafe { self.d().seek.unwrap()(self.0, off, whence) }
        }
        fn read(&self, n: usize) -> Vec<u8> {
            let mut v = vec![0u8; n];
            let got = unsafe { self.d().read.unwrap()(self.0, v.as_mut_ptr().cast(), n) };
            v.truncate(got as usize);
            v
        }
        fn write(&self, b: &[u8]) -> isize {
            unsafe { self.d().write.unwrap()(self.0, b.as_ptr().cast(), b.len()) }
        }
        fn map(&self, n: usize) -> *mut u8 {
            unsafe {
                self.d().map.unwrap()(self.0, n, 2 /* MAP_WRITE */).cast()
            }
        }
        fn unmap(&self, p: *mut u8, n: usize) {
            unsafe { self.d().unmap.unwrap()(self.0, p.cast(), n) }
        }
        fn truncate(&self, n: usize) {
            unsafe { self.d().truncate.unwrap()(self.0, n) }
        }
        fn sync(&self) -> bool {
            unsafe { self.d().sync.unwrap()(self.0, ptr::null_mut(), 0) }
        }
        fn close(self) -> bool {
            unsafe { self.d().close.unwrap()(self.0) }
        }
        fn cap(&self) -> usize {
            unsafe { (*self.0.cast::<SaveFile>()).cap }
        }
    }

    fn tmpdir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("emuneko-vfile-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn size_is_length_not_capacity() {
        let d = tmpdir("size");
        let (vf, _) = Vf::new(&d.join("a.sav"), None);
        assert_eq!(vf.size(), 0);
        assert!(vf.cap() >= MIN_CAPACITY);
        let (vf2, _) = Vf::new(&d.join("b.sav"), Some(vec![1; 512]));
        assert_eq!(vf2.size(), 512);
        assert_eq!(vf2.read(1000), vec![1; 512]);
        assert!(vf.close() && vf2.close());
    }

    #[test]
    fn truncate_fills_with_ff_and_shrinks() {
        let d = tmpdir("trunc");
        let (vf, _) = Vf::new(&d.join("a.sav"), Some(vec![7; 4]));
        vf.truncate(8);
        assert_eq!(vf.size(), 8);
        assert_eq!(vf.read(8), [7, 7, 7, 7, 0xFF, 0xFF, 0xFF, 0xFF]);
        vf.truncate(2);
        assert_eq!(vf.size(), 2);
        vf.truncate(4);
        vf.seek(0, clib::SEEK_SET);
        assert_eq!(vf.read(8), [7, 7, 0xFF, 0xFF]);
        // Growth beyond the initial capacity (unmapped) works too.
        vf.truncate(1 << 20);
        assert_eq!(vf.size(), 1 << 20);
        vf.seek(-1, clib::SEEK_END);
        assert_eq!(vf.read(4), [0xFF]);
        assert!(vf.close());
    }

    #[test]
    fn map_is_stable_and_writes_through() {
        let d = tmpdir("map");
        let (vf, _) = Vf::new(&d.join("a.sav"), None);
        vf.truncate(0x1_0000);
        let p = vf.map(0x1_0000);
        assert!(!p.is_null());
        unsafe { *p.add(5) = 0x42 };
        // The RTC trailer, written while mapped: within capacity, no move.
        vf.seek(0x1_0000, clib::SEEK_SET);
        assert_eq!(vf.write(&[9; 16]), 16);
        assert_eq!(vf.size(), 0x1_0010);
        vf.unmap(p, 0x1_0000);
        // Grow to 128K while unmapped (flash bank switch), remap: same
        // pointer (it fits the capacity), old data intact, new half 0xFF.
        vf.truncate(0x2_0000);
        let q = vf.map(0x2_0000);
        assert_eq!(p, q);
        unsafe {
            assert_eq!(*q.add(5), 0x42);
            assert_eq!(*q.add(0x1_0010), 0xFF);
        }
        vf.unmap(q, 0x2_0000);
        assert!(vf.close());
    }

    #[test]
    fn growth_while_mapped_fails_instead_of_moving() {
        let d = tmpdir("mapgrow");
        let (vf, status) = Vf::new(&d.join("a.sav"), None);
        let p = vf.map(0x8000);
        vf.seek(vf.cap() as i64, clib::SEEK_SET);
        assert_eq!(vf.write(&[1]), -1);
        assert!(status.error().is_some());
        vf.unmap(p, 0x8000);
        assert!(vf.close());
    }

    #[test]
    fn seek_and_write_past_end_extend() {
        let d = tmpdir("seek");
        let (vf, _) = Vf::new(&d.join("a.sav"), Some(vec![1, 2]));
        assert_eq!(vf.seek(0, clib::SEEK_END), 2);
        assert_eq!(vf.seek(2, clib::SEEK_CUR), 4);
        assert_eq!(vf.seek(-10, clib::SEEK_CUR), -1);
        assert_eq!(vf.write(&[5, 6]), 2);
        assert_eq!(vf.size(), 6);
        assert_eq!(vf.seek(0, clib::SEEK_CUR), 6);
        vf.seek(0, clib::SEEK_SET);
        assert_eq!(vf.read(10), [1, 2, 0xFF, 0xFF, 5, 6]);
        assert_eq!(vf.read(10), Vec::<u8>::new());
        assert!(vf.close());
    }

    #[test]
    fn sync_writes_atomically_and_only_on_change() {
        let d = tmpdir("sync");
        let path = d.join("a.sav");
        let (vf, status) = Vf::new(&path, None);
        vf.truncate(512);
        let p = vf.map(512);
        // Blank: no file created.
        assert!(vf.sync());
        assert!(!path.exists());
        unsafe { *p = 0 };
        assert!(vf.sync());
        let on_disk = fs::read(&path).unwrap();
        assert_eq!(on_disk.len(), 512);
        assert_eq!(on_disk[0], 0);
        assert!(!d.join("a.sav.tmp").exists());
        assert_eq!(status.writes(), 1);
        // No change: no write.
        assert!(vf.sync());
        assert_eq!(status.writes(), 1);
        // Injected failure between temp file and rename: old file intact,
        // no temp left, error recorded.
        unsafe { *p = 1 };
        FAIL_BEFORE_RENAME.with(|f| f.set(true));
        assert!(!vf.sync());
        assert_eq!(fs::read(&path).unwrap(), on_disk);
        assert!(!d.join("a.sav.tmp").exists());
        assert!(status.error().unwrap().contains("injected"));
        // Next sync succeeds and clears the error.
        assert!(vf.sync());
        assert_eq!(fs::read(&path).unwrap()[0], 1);
        assert!(status.error().is_none());
        vf.unmap(p, 512);
        assert!(vf.close());
    }

    #[test]
    fn close_flushes_and_frees_once() {
        let d = tmpdir("close");
        let path = d.join("a.sav");
        let before = LIVE.with(Cell::get);
        let (vf, status) = Vf::new(&path, None);
        assert_eq!(LIVE.with(Cell::get), before + 1);
        assert_eq!(vf.write(&[0x12; 100]), 100);
        assert!(vf.close());
        assert_eq!(LIVE.with(Cell::get), before);
        assert_eq!(fs::read(&path).unwrap(), vec![0x12; 100]);
        assert_eq!(status.writes(), 1);
    }

    #[test]
    fn trailer_write_persists_immediately() {
        let d = tmpdir("rtc");
        let path = d.join("a.sav");
        let (vf, _) = Vf::new(&path, Some(vec![0; 0x8000]));
        let p = vf.map(0x8000);
        vf.unmap(p, 0x8000);
        vf.seek(0x8000, clib::SEEK_SET);
        vf.write(&[3; 16]);
        let disk = fs::read(&path).unwrap();
        assert_eq!(disk.len(), 0x8010);
        assert_eq!(disk[0x8000..], [3; 16]);
        assert!(vf.close());
    }

    #[test]
    fn write_failure_is_recorded_not_dropped() {
        let d = tmpdir("ro");
        let path = d.join("missing-dir").join("a.sav");
        let (vf, status) = Vf::new(&path, None);
        vf.write(&[0; 10]);
        assert!(!vf.sync());
        assert!(status.error().unwrap().contains("a.sav"));
        assert!(!vf.close());
    }
}
