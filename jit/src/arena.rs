//! Strict W^X executable code arena (Android 10-15 SELinux & 16 KiB page safe)
//! and lock-free probe-0 compiled-function lookup table keyed by 32-bit guest VA.

use crate::cpu::AcJitFn;
use std::collections::HashMap;
use std::ptr;
use std::sync::atomic::{AtomicPtr, AtomicU32, Ordering};
use std::sync::Mutex;

pub const CACHE_SLOTS: usize = 1 << 18; // 262,144 slots (~4 MiB)
pub const CACHE_MASK: usize = CACHE_SLOTS - 1;
const CHUNK_SIZE: usize = 4 * 1024 * 1024; // 4 MiB W^X slabs

#[repr(C)]
pub struct Slot {
    pub target: AtomicU32,
    _pad: u32,
    pub fn_ptr: AtomicPtr<u8>,
}

const _: () = assert!(core::mem::size_of::<Slot>() == 16);

pub struct CodeTable {
    slots: Box<[Slot]>,
    fallback: Mutex<HashMap<u32, AcJitFn>>,
}

impl CodeTable {
    pub fn new() -> Self {
        let mut v = Vec::with_capacity(CACHE_SLOTS);
        for _ in 0..CACHE_SLOTS {
            v.push(Slot {
                target: AtomicU32::new(0),
                _pad: 0,
                fn_ptr: AtomicPtr::new(ptr::null_mut()),
            });
        }
        Self {
            slots: v.into_boxed_slice(),
            fallback: Mutex::new(HashMap::new()),
        }
    }

    #[inline(always)]
    pub fn slots_ptr(&self) -> *const Slot {
        self.slots.as_ptr()
    }

    #[inline(always)]
    fn hash(target: u32) -> usize {
        ((target.wrapping_mul(0x9E37_79B1)) >> 14) as usize & CACHE_MASK
    }

    #[inline(always)]
    pub fn get(&self, target: u32) -> Option<AcJitFn> {
        if target == 0 {
            return None;
        }
        let h = Self::hash(target);
        let slot0 = unsafe { self.slots.get_unchecked(h) };
        let k0 = slot0.target.load(Ordering::Relaxed);
        if k0 == target {
            let p = slot0.fn_ptr.load(Ordering::Acquire);
            if !p.is_null() {
                return Some(unsafe { core::mem::transmute::<*mut u8, AcJitFn>(p) });
            }
        } else if k0 == 0 {
            return None;
        }
        self.get_slow(target, h)
    }

    #[cold]
    #[inline(never)]
    fn get_slow(&self, target: u32, h: usize) -> Option<AcJitFn> {
        for probe in 1..8 {
            let slot = &self.slots[(h + probe) & CACHE_MASK];
            let k = slot.target.load(Ordering::Relaxed);
            if k == target {
                let p = slot.fn_ptr.load(Ordering::Acquire);
                if !p.is_null() {
                    return Some(unsafe { core::mem::transmute::<*mut u8, AcJitFn>(p) });
                }
            } else if k == 0 {
                return None;
            }
        }
        self.fallback.lock().unwrap().get(&target).copied()
    }

    pub fn insert(&self, target: u32, func: AcJitFn) {
        if target == 0 {
            return;
        }
        let ptr_val = func as *mut u8;
        let h = Self::hash(target);
        for probe in 0..8 {
            let slot = &self.slots[(h + probe) & CACHE_MASK];
            let cur = slot.target.load(Ordering::Relaxed);
            if cur == target {
                slot.fn_ptr.store(ptr_val, Ordering::Release);
                return;
            }
            if cur == 0
                && slot
                    .target
                    .compare_exchange(0, target, Ordering::AcqRel, Ordering::Relaxed)
                    .is_ok()
            {
                slot.fn_ptr.store(ptr_val, Ordering::Release);
                return;
            }
        }
        self.fallback.lock().unwrap().insert(target, func);
    }
}

struct Slab {
    base: *mut u8,
    len: usize,
    used: usize,
}
unsafe impl Send for Slab {}

/// Strict W^X arena: switches current slab RX -> RW -> copy -> RX + icache flush.
/// Never maps a page PROT_WRITE|PROT_EXEC simultaneously (Android SELinux safe).
pub struct WxArena {
    slabs: Mutex<Vec<Slab>>,
    page_size: usize,
}

impl WxArena {
    pub fn new() -> Self {
        let ps = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
        let page_size = if ps > 0 { ps as usize } else { 4096 };
        Self {
            slabs: Mutex::new(Vec::new()),
            page_size,
        }
    }

    fn alloc_slab(&self, min_size: usize) -> Result<Slab, String> {
        let size = (min_size.max(CHUNK_SIZE) + self.page_size - 1) & !(self.page_size - 1);
        let p = unsafe {
            libc::mmap(
                ptr::null_mut(),
                size,
                libc::PROT_READ | libc::PROT_EXEC,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
                -1,
                0,
            )
        };
        if p == libc::MAP_FAILED {
            return Err(format!("mmap W^X slab failed (size={size})"));
        }
        Ok(Slab {
            base: p as *mut u8,
            len: size,
            used: 0,
        })
    }

    /// Emit machine code bytes aligned to 16 bytes into an executable W^X page.
    pub fn emit(&self, code: &[u8]) -> Result<*const u8, String> {
        if code.is_empty() {
            return Err("empty machine code".into());
        }
        let mut slabs = self.slabs.lock().unwrap();
        let need = (code.len() + 15) & !15;
        let has_room = slabs.last().map(|s| s.used + need <= s.len).unwrap_or(false);
        if !has_room {
            let slab = self.alloc_slab(need)?;
            slabs.push(slab);
        }
        let slab = slabs.last_mut().unwrap();
        let start_off = slab.used;
        let end_off = start_off + need;
        let page_start = start_off & !(self.page_size - 1);
        let page_end = (end_off + self.page_size - 1) & !(self.page_size - 1);
        let prot_ptr = unsafe { slab.base.add(page_start) };
        let prot_len = page_end - page_start;

        if unsafe { libc::mprotect(prot_ptr as *mut _, prot_len, libc::PROT_READ | libc::PROT_WRITE) } != 0 {
            return Err("mprotect RW failed".into());
        }
        let dst = unsafe { slab.base.add(start_off) };
        unsafe {
            ptr::copy_nonoverlapping(code.as_ptr(), dst, code.len());
            if need > code.len() {
                ptr::write_bytes(dst.add(code.len()), 0, need - code.len());
            }
        }
        if unsafe { libc::mprotect(prot_ptr as *mut _, prot_len, libc::PROT_READ | libc::PROT_EXEC) } != 0 {
            return Err("mprotect RX failed".into());
        }
        clear_icache(dst, code.len());
        slab.used = end_off;
        Ok(dst)
    }

    /// Batch-emit many cached code blobs while keeping each newly allocated slab RW until full,
    /// cutting warm-cache startup `mprotect` syscalls from ~50,000 down to ~10.
    pub fn emit_batch(&self, items: &[&[u8]]) -> Result<Vec<*const u8>, String> {
        let mut out = Vec::with_capacity(items.len());
        if items.is_empty() {
            return Ok(out);
        }
        let mut slabs = self.slabs.lock().unwrap();
        let mut cur_rw_start: Option<usize> = None;

        let flush_slab = |slab: &Slab, start_off: usize, page_size: usize| -> Result<(), String> {
            if slab.used <= start_off {
                return Ok(());
            }
            let page_start = start_off & !(page_size - 1);
            let page_end = (slab.used + page_size - 1) & !(page_size - 1);
            let prot_ptr = unsafe { slab.base.add(page_start) };
            let prot_len = page_end - page_start;
            if unsafe { libc::mprotect(prot_ptr as *mut _, prot_len, libc::PROT_READ | libc::PROT_EXEC) } != 0 {
                return Err("mprotect RX failed in batch".into());
            }
            clear_icache(unsafe { slab.base.add(start_off) }, slab.used - start_off);
            Ok(())
        };

        for &code in items {
            if code.is_empty() {
                return Err("empty machine code".into());
            }
            let need = (code.len() + 15) & !15;
            let has_room = slabs.last().map(|s| s.used + need <= s.len).unwrap_or(false);
            if !has_room {
                if let Some(st) = cur_rw_start.take() {
                    if let Some(prev) = slabs.last() {
                        flush_slab(prev, st, self.page_size)?;
                    }
                }
                let size = (need.max(CHUNK_SIZE) + self.page_size - 1) & !(self.page_size - 1);
                let p = unsafe {
                    libc::mmap(
                        ptr::null_mut(),
                        size,
                        libc::PROT_READ | libc::PROT_WRITE,
                        libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
                        -1,
                        0,
                    )
                };
                if p == libc::MAP_FAILED {
                    return Err(format!("mmap W^X batch slab failed (size={size})"));
                }
                slabs.push(Slab {
                    base: p as *mut u8,
                    len: size,
                    used: 0,
                });
                cur_rw_start = Some(0);
            } else if cur_rw_start.is_none() {
                let slab = slabs.last().unwrap();
                let st = slab.used;
                let page_start = st & !(self.page_size - 1);
                if unsafe {
                    libc::mprotect(
                        slab.base.add(page_start) as *mut _,
                        slab.len - page_start,
                        libc::PROT_READ | libc::PROT_WRITE,
                    )
                } != 0
                {
                    return Err("mprotect RW failed in batch".into());
                }
                cur_rw_start = Some(st);
            }
            let slab = slabs.last_mut().unwrap();
            let dst = unsafe { slab.base.add(slab.used) };
            unsafe {
                ptr::copy_nonoverlapping(code.as_ptr(), dst, code.len());
                if need > code.len() {
                    ptr::write_bytes(dst.add(code.len()), 0, need - code.len());
                }
            }
            slab.used += need;
            out.push(dst as *const u8);
        }

        if let Some(st) = cur_rw_start {
            if let Some(last) = slabs.last() {
                flush_slab(last, st, self.page_size)?;
            }
        }
        Ok(out)
    }
}

#[inline]
fn clear_icache(start: *const u8, len: usize) {
    #[cfg(target_arch = "aarch64")]
    unsafe {
        let mut ctr: u64;
        core::arch::asm!("mrs {}, ctr_el0", out(reg) ctr, options(nomem, nostack, preserves_flags));
        let dline = 4usize << ((ctr >> 16) & 0xf);
        let iline = 4usize << (ctr & 0xf);
        let s = start as usize;
        let e = s + len;
        let mut p = s & !(dline - 1);
        while p < e {
            core::arch::asm!("dc cvau, {}", in(reg) p, options(nostack, preserves_flags));
            p += dline;
        }
        core::arch::asm!("dsb ish", options(nostack, preserves_flags));
        let mut q = s & !(iline - 1);
        while q < e {
            core::arch::asm!("ic ivau, {}", in(reg) q, options(nostack, preserves_flags));
            q += iline;
        }
        core::arch::asm!("dsb ish; isb", options(nostack, preserves_flags));
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        let _ = (start, len);
    }
}
