//! Runtime helpers callable from Cranelift JIT-compiled x86-32 machine code.
//! Every helper has a stable `HelperId` for ASLR-safe relocatable disk caching.

use crate::cpu::*;
use crate::mmx::{ac_jit_mmx_op, ac_jit_sse_op};
use crate::x87::{ac_jit_fp_recenter, ac_jit_x87_op};
use std::sync::atomic::{AtomicU16, AtomicU32, AtomicU64, AtomicU8, Ordering};

/// Stable helper IDs for position-independent relocatable machine code (`cache.rs`).
#[repr(u16)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum HelperId {
    CallGuest = 0,
    Div32 = 1,
    MulExt = 2,
    RepString = 3,
    Cpuid = 4,
    Rdtsc = 5,
    LockCmpxchg = 6,
    LockCmpxchg8b = 7,
    LockXadd = 8,
    X87Op = 9,
    MmxOp = 10,
    SseOp = 11,
    YieldCheck = 12,
    Unimpl = 13,
    MainTableSlots = 14,
    FpRecenter = 15,
}

pub const HELPER_COUNT: usize = 16;

pub fn helper_address(id: u16) -> Option<u64> {
    let ptr: usize = match id {
        0 => crate::ac_jit_call as *const () as usize,
        1 => ac_jit_div32 as *const () as usize,
        2 => ac_jit_mul_ext as *const () as usize,
        3 => ac_jit_rep_string as *const () as usize,
        4 => ac_jit_cpuid as *const () as usize,
        5 => ac_jit_rdtsc as *const () as usize,
        6 => ac_jit_lock_cmpxchg as *const () as usize,
        7 => ac_jit_lock_cmpxchg8b as *const () as usize,
        8 => ac_jit_lock_xadd as *const () as usize,
        9 => ac_jit_x87_op as *const () as usize,
        10 => ac_jit_mmx_op as *const () as usize,
        11 => ac_jit_sse_op as *const () as usize,
        12 => ac_jit_yield_check as *const () as usize,
        13 => ac_jit_unimpl as *const () as usize,
        14 => return Some(crate::main_table_slots_addr()),
        15 => ac_jit_fp_recenter as *const () as usize,
        _ => return None,
    };
    Some(ptr as u64)
}

extern "C" {
    pub fn tm_machine_yield() -> i32;
    pub fn ac_jit_fatal_unimpl(va: u32, desc: *const core::ffi::c_char) -> !;
}

#[inline(always)]
pub unsafe fn g2h(mem_base: usize, va: u32) -> *mut u8 {
    (mem_base.wrapping_add(va as usize)) as *mut u8
}

#[inline(always)]
pub unsafe fn rd8(mem_base: usize, va: u32) -> u8 {
    core::ptr::read_unaligned(g2h(mem_base, va))
}
#[inline(always)]
pub unsafe fn rd16(mem_base: usize, va: u32) -> u16 {
    core::ptr::read_unaligned(g2h(mem_base, va) as *const u16)
}
#[inline(always)]
pub unsafe fn rd32(mem_base: usize, va: u32) -> u32 {
    core::ptr::read_unaligned(g2h(mem_base, va) as *const u32)
}
#[inline(always)]
pub unsafe fn rd64(mem_base: usize, va: u32) -> u64 {
    core::ptr::read_unaligned(g2h(mem_base, va) as *const u64)
}
#[inline(always)]
pub unsafe fn wr8(mem_base: usize, va: u32, v: u8) {
    core::ptr::write_unaligned(g2h(mem_base, va), v);
}
#[inline(always)]
pub unsafe fn wr16(mem_base: usize, va: u32, v: u16) {
    core::ptr::write_unaligned(g2h(mem_base, va) as *mut u16, v);
}
#[inline(always)]
pub unsafe fn wr32(mem_base: usize, va: u32, v: u32) {
    core::ptr::write_unaligned(g2h(mem_base, va) as *mut u32, v);
}
#[inline(always)]
pub unsafe fn wr64(mem_base: usize, va: u32, v: u64) {
    core::ptr::write_unaligned(g2h(mem_base, va) as *mut u64, v);
}

#[inline(always)]
pub fn parity8(v: u8) -> u32 {
    if (v.count_ones() & 1) == 0 {
        FLAG_PF
    } else {
        0
    }
}

pub fn sub_flags(a: u32, b: u32, size: u32) -> u32 {
    let bits = size * 8;
    let mask = if bits == 32 { u32::MAX } else { (1u32 << bits) - 1 };
    let sign = 1u32 << (bits - 1);
    let ua = a & mask;
    let ub = b & mask;
    let res = ua.wrapping_sub(ub) & mask;
    let mut f = 0u32;
    if ua < ub {
        f |= FLAG_CF;
    }
    if res == 0 {
        f |= FLAG_ZF;
    }
    if (res & sign) != 0 {
        f |= FLAG_SF;
    }
    if (((ua ^ ub) & (ua ^ res)) & sign) != 0 {
        f |= FLAG_OF;
    }
    if ((ua ^ ub ^ res) & 0x10) != 0 {
        f |= FLAG_AF;
    }
    f |= parity8(res as u8);
    f
}

pub fn add_flags(a: u32, b: u32, size: u32) -> u32 {
    let bits = size * 8;
    let mask = if bits == 32 { u32::MAX } else { (1u32 << bits) - 1 };
    let sign = 1u32 << (bits - 1);
    let ua = a & mask;
    let ub = b & mask;
    let sum = (ua as u64) + (ub as u64);
    let res = (sum as u32) & mask;
    let mut f = 0u32;
    if (sum >> bits) != 0 {
        f |= FLAG_CF;
    }
    if res == 0 {
        f |= FLAG_ZF;
    }
    if (res & sign) != 0 {
        f |= FLAG_SF;
    }
    if ((!(ua ^ ub) & (ua ^ res)) & sign) != 0 {
        f |= FLAG_OF;
    }
    if ((ua ^ ub ^ res) & 0x10) != 0 {
        f |= FLAG_AF;
    }
    f |= parity8(res as u8);
    f
}

/// 8/16/32-bit unsigned DIV and signed IDIV.
#[no_mangle]
pub unsafe extern "C" fn ac_jit_div32(c: *mut RecompCpu, divisor: u32, size: u32, signed: u32) {
    let cpu = &mut *c;
    match (size, signed != 0) {
        (1, false) => {
            let den = (divisor & 0xFF) as u16;
            if den == 0 {
                return;
            }
            let num = (cpu.c_eax & 0xFFFF) as u16;
            let q = (num / den) as u32;
            let r = (num % den) as u32;
            cpu.c_eax = (cpu.c_eax & 0xFFFF_0000) | (q & 0xFF) | ((r & 0xFF) << 8);
        }
        (1, true) => {
            let den = (divisor as i8) as i16;
            if den == 0 {
                return;
            }
            let num = (cpu.c_eax as u16) as i16;
            if num == i16::MIN && den == -1 {
                return;
            }
            let q = (num / den) as i8 as u8 as u32;
            let r = (num % den) as i8 as u8 as u32;
            cpu.c_eax = (cpu.c_eax & 0xFFFF_0000) | q | (r << 8);
        }
        (2, false) => {
            let den = (divisor & 0xFFFF) as u32;
            if den == 0 {
                return;
            }
            let num = ((cpu.c_edx & 0xFFFF) << 16) | (cpu.c_eax & 0xFFFF);
            let q = (num / den) & 0xFFFF;
            let r = (num % den) & 0xFFFF;
            cpu.c_eax = (cpu.c_eax & 0xFFFF_0000) | q;
            cpu.c_edx = (cpu.c_edx & 0xFFFF_0000) | r;
        }
        (2, true) => {
            let den = (divisor as i16) as i32;
            if den == 0 {
                return;
            }
            let num = (((cpu.c_edx & 0xFFFF) << 16) | (cpu.c_eax & 0xFFFF)) as i32;
            if num == i32::MIN && den == -1 {
                return;
            }
            let q = (num / den) as i16 as u16 as u32;
            let r = (num % den) as i16 as u16 as u32;
            cpu.c_eax = (cpu.c_eax & 0xFFFF_0000) | q;
            cpu.c_edx = (cpu.c_edx & 0xFFFF_0000) | r;
        }
        (4, false) => {
            let den = divisor as u64;
            if den == 0 {
                return;
            }
            let num = ((cpu.c_edx as u64) << 32) | (cpu.c_eax as u64);
            cpu.c_eax = (num / den) as u32;
            cpu.c_edx = (num % den) as u32;
        }
        (4, true) => {
            let den = (divisor as i32) as i64;
            if den == 0 {
                return;
            }
            let num = (((cpu.c_edx as u64) << 32) | (cpu.c_eax as u64)) as i64;
            if num == i64::MIN && den == -1 {
                return;
            }
            cpu.c_eax = (num / den) as i32 as u32;
            cpu.c_edx = (num % den) as i32 as u32;
        }
        _ => {}
    }
}

/// 8/16/32-bit one-operand MUL and IMUL. Returns 1 if CF/OF should be set, else 0.
#[no_mangle]
pub unsafe extern "C" fn ac_jit_mul_ext(c: *mut RecompCpu, rhs: u32, size: u32, signed: u32) -> u32 {
    let cpu = &mut *c;
    match (size, signed != 0) {
        (1, false) => {
            let p = (cpu.c_eax & 0xFF) * (rhs & 0xFF);
            cpu.c_eax = (cpu.c_eax & 0xFFFF_0000) | (p & 0xFFFF);
            u32::from((p >> 8) != 0)
        }
        (1, true) => {
            let p = ((cpu.c_eax as i8) as i16) * ((rhs as i8) as i16);
            cpu.c_eax = (cpu.c_eax & 0xFFFF_0000) | ((p as u16) as u32);
            u32::from(p != (p as i8 as i16))
        }
        (2, false) => {
            let p = (cpu.c_eax & 0xFFFF) * (rhs & 0xFFFF);
            cpu.c_eax = (cpu.c_eax & 0xFFFF_0000) | (p & 0xFFFF);
            cpu.c_edx = (cpu.c_edx & 0xFFFF_0000) | (p >> 16);
            u32::from((p >> 16) != 0)
        }
        (2, true) => {
            let p = ((cpu.c_eax as i16) as i32) * ((rhs as i16) as i32);
            cpu.c_eax = (cpu.c_eax & 0xFFFF_0000) | ((p as u16) as u32);
            cpu.c_edx = (cpu.c_edx & 0xFFFF_0000) | (((p >> 16) as u16) as u32);
            u32::from(p != (p as i16 as i32))
        }
        (4, false) => {
            let p = (cpu.c_eax as u64) * (rhs as u64);
            cpu.c_eax = p as u32;
            cpu.c_edx = (p >> 32) as u32;
            u32::from(cpu.c_edx != 0)
        }
        (4, true) => {
            let p = ((cpu.c_eax as i32) as i64) * ((rhs as i32) as i64);
            cpu.c_eax = p as u32;
            cpu.c_edx = (p >> 32) as u32;
            u32::from(p != (p as i32 as i64))
        }
        _ => 0,
    }
}

// String op codes: 0=MOVS, 1=STOS, 2=LODS, 3=CMPS, 4=SCAS
// rep_kind: 0=none, 1=REP/REPE, 2=REPNE
#[no_mangle]
pub unsafe extern "C" fn ac_jit_rep_string(
    c: *mut RecompCpu,
    mem_base: usize,
    op: u32,
    elem_size: u32,
    rep_kind: u32,
) {
    let cpu = &mut *c;
    let df = (cpu.c_flag_k & FLAG_DF) != 0;
    let step: u32 = if df {
        elem_size.wrapping_neg()
    } else {
        elem_size
    };
    let count: u32 = if rep_kind != 0 { cpu.c_ecx } else { 1 };
    if count == 0 {
        return;
    }

    // Fast path for REP MOVS / REP STOS forward (very common in memcpy/memset).
    if rep_kind != 0 && !df && op == 0 {
        let bytes = (count as usize).saturating_mul(elem_size as usize);
        let src = cpu.c_esi;
        let dst = cpu.c_edi;
        let overlap_fwd = dst > src && (dst - src) < (bytes as u32);
        if !overlap_fwd {
            core::ptr::copy(g2h(mem_base, src), g2h(mem_base, dst), bytes);
        } else {
            let mut s = src;
            let mut d = dst;
            for _ in 0..count {
                match elem_size {
                    1 => wr8(mem_base, d, rd8(mem_base, s)),
                    2 => wr16(mem_base, d, rd16(mem_base, s)),
                    4 => wr32(mem_base, d, rd32(mem_base, s)),
                    _ => {}
                }
                s = s.wrapping_add(elem_size);
                d = d.wrapping_add(elem_size);
            }
        }
        cpu.c_esi = src.wrapping_add(bytes as u32);
        cpu.c_edi = dst.wrapping_add(bytes as u32);
        cpu.c_ecx = 0;
        return;
    }

    if rep_kind != 0 && !df && op == 1 && elem_size == 1 {
        let bytes = count as usize;
        core::ptr::write_bytes(g2h(mem_base, cpu.c_edi), cpu.c_eax as u8, bytes);
        cpu.c_edi = cpu.c_edi.wrapping_add(count);
        cpu.c_ecx = 0;
        return;
    }

    if rep_kind != 0 && !df && op == 1 && elem_size == 4 && cpu.c_eax == 0 {
        let bytes = (count as usize) * 4;
        core::ptr::write_bytes(g2h(mem_base, cpu.c_edi), 0, bytes);
        cpu.c_edi = cpu.c_edi.wrapping_add(bytes as u32);
        cpu.c_ecx = 0;
        return;
    }

    let mut rem = count;
    while rem > 0 {
        rem -= 1;
        match op {
            0 => {
                // MOVS
                match elem_size {
                    1 => wr8(mem_base, cpu.c_edi, rd8(mem_base, cpu.c_esi)),
                    2 => wr16(mem_base, cpu.c_edi, rd16(mem_base, cpu.c_esi)),
                    4 => wr32(mem_base, cpu.c_edi, rd32(mem_base, cpu.c_esi)),
                    _ => {}
                }
                cpu.c_esi = cpu.c_esi.wrapping_add(step);
                cpu.c_edi = cpu.c_edi.wrapping_add(step);
            }
            1 => {
                // STOS
                match elem_size {
                    1 => wr8(mem_base, cpu.c_edi, cpu.c_eax as u8),
                    2 => wr16(mem_base, cpu.c_edi, cpu.c_eax as u16),
                    4 => wr32(mem_base, cpu.c_edi, cpu.c_eax),
                    _ => {}
                }
                cpu.c_edi = cpu.c_edi.wrapping_add(step);
            }
            2 => {
                // LODS
                match elem_size {
                    1 => cpu.c_eax = (cpu.c_eax & !0xFF) | (rd8(mem_base, cpu.c_esi) as u32),
                    2 => cpu.c_eax = (cpu.c_eax & !0xFFFF) | (rd16(mem_base, cpu.c_esi) as u32),
                    4 => cpu.c_eax = rd32(mem_base, cpu.c_esi),
                    _ => {}
                }
                cpu.c_esi = cpu.c_esi.wrapping_add(step);
            }
            3 => {
                // CMPS: [esi] - [edi]
                let (a, b) = match elem_size {
                    1 => (rd8(mem_base, cpu.c_esi) as u32, rd8(mem_base, cpu.c_edi) as u32),
                    2 => (rd16(mem_base, cpu.c_esi) as u32, rd16(mem_base, cpu.c_edi) as u32),
                    _ => (rd32(mem_base, cpu.c_esi), rd32(mem_base, cpu.c_edi)),
                };
                cpu.c_esi = cpu.c_esi.wrapping_add(step);
                cpu.c_edi = cpu.c_edi.wrapping_add(step);
                let fl = sub_flags(a, b, elem_size);
                cpu.c_flag_k = (cpu.c_flag_k & !FLAG_ARITH) | fl;
                let zf = (fl & FLAG_ZF) != 0;
                if (rep_kind == 1 && !zf) || (rep_kind == 2 && zf) {
                    break;
                }
            }
            4 => {
                // SCAS: al/ax/eax - [edi]
                let (a, b) = match elem_size {
                    1 => (cpu.c_eax & 0xFF, rd8(mem_base, cpu.c_edi) as u32),
                    2 => (cpu.c_eax & 0xFFFF, rd16(mem_base, cpu.c_edi) as u32),
                    _ => (cpu.c_eax, rd32(mem_base, cpu.c_edi)),
                };
                cpu.c_edi = cpu.c_edi.wrapping_add(step);
                let fl = sub_flags(a, b, elem_size);
                cpu.c_flag_k = (cpu.c_flag_k & !FLAG_ARITH) | fl;
                let zf = (fl & FLAG_ZF) != 0;
                if (rep_kind == 1 && !zf) || (rep_kind == 2 && zf) {
                    break;
                }
            }
            _ => break,
        }
    }
    if rep_kind != 0 {
        cpu.c_ecx = rem;
    }
}

/// Virtual Pentium 4 CPUID (x87/TSC/CX8/CMOV/MMX/SSE/SSE2 only, matching `guest_prelude.h`).
#[no_mangle]
pub unsafe extern "C" fn ac_jit_cpuid(c: *mut RecompCpu) {
    let cpu = &mut *c;
    let leaf = cpu.c_eax;
    cpu.c_eax = 0;
    cpu.c_ebx = 0;
    cpu.c_ecx = 0;
    cpu.c_edx = 0;
    if leaf == 0 {
        cpu.c_eax = 1;
        cpu.c_ebx = 0x756e6547;
        cpu.c_edx = 0x49656e69;
        cpu.c_ecx = 0x6c65746e;
    } else if leaf == 1 {
        cpu.c_eax = 0x00000F29;
        cpu.c_ebx = 0x00040800;
        cpu.c_edx = (1 << 0) | (1 << 4) | (1 << 5) | (1 << 8) | (1 << 15) | (1 << 23) | (1 << 24) | (1 << 25) | (1 << 26);
    } else if leaf == 0x80000000 {
        cpu.c_eax = 0x80000001;
    }
}

/// Virtual 1 GHz RDTSC via CLOCK_MONOTONIC (matching `guest_prelude.h`).
#[no_mangle]
pub unsafe extern "C" fn ac_jit_rdtsc(c: *mut RecompCpu) {
    let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts);
    let ticks = (ts.tv_sec as u64).wrapping_mul(1_000_000_000).wrapping_add(ts.tv_nsec as u64);
    let cpu = &mut *c;
    cpu.c_eax = ticks as u32;
    cpu.c_edx = (ticks >> 32) as u32;
}

/// CMPXCHG (1/2/4 bytes, with atomic semantics). Updates EAX and arithmetic flags.
#[no_mangle]
pub unsafe extern "C" fn ac_jit_lock_cmpxchg(
    c: *mut RecompCpu,
    mem_base: usize,
    va: u32,
    new_val: u32,
    size: u32,
) {
    let cpu = &mut *c;
    let ptr = g2h(mem_base, va);
    let (old, expected) = match size {
        1 => {
            let exp = cpu.c_eax as u8;
            let a = &*(ptr as *const AtomicU8);
            match a.compare_exchange(exp, new_val as u8, Ordering::SeqCst, Ordering::SeqCst) {
                Ok(v) => (v as u32, exp as u32),
                Err(v) => {
                    cpu.c_eax = (cpu.c_eax & !0xFF) | (v as u32);
                    (v as u32, exp as u32)
                }
            }
        }
        2 => {
            let exp = cpu.c_eax as u16;
            if (ptr as usize & 1) == 0 {
                let a = &*(ptr as *const AtomicU16);
                match a.compare_exchange(exp, new_val as u16, Ordering::SeqCst, Ordering::SeqCst) {
                    Ok(v) => (v as u32, exp as u32),
                    Err(v) => {
                        cpu.c_eax = (cpu.c_eax & !0xFFFF) | (v as u32);
                        (v as u32, exp as u32)
                    }
                }
            } else {
                let cur = rd16(mem_base, va);
                if cur == exp {
                    wr16(mem_base, va, new_val as u16);
                } else {
                    cpu.c_eax = (cpu.c_eax & !0xFFFF) | (cur as u32);
                }
                (cur as u32, exp as u32)
            }
        }
        _ => {
            let exp = cpu.c_eax;
            if (ptr as usize & 3) == 0 {
                let a = &*(ptr as *const AtomicU32);
                match a.compare_exchange(exp, new_val, Ordering::SeqCst, Ordering::SeqCst) {
                    Ok(v) => (v, exp),
                    Err(v) => {
                        cpu.c_eax = v;
                        (v, exp)
                    }
                }
            } else {
                let cur = rd32(mem_base, va);
                if cur == exp {
                    wr32(mem_base, va, new_val);
                } else {
                    cpu.c_eax = cur;
                }
                (cur, exp)
            }
        }
    };
    let fl = sub_flags(expected, old, size);
    cpu.c_flag_k = (cpu.c_flag_k & !FLAG_ARITH) | fl;
}

/// CMPXCHG8B: compares EDX:EAX with [va]; if equal stores ECX:EBX and sets ZF=1, else loads [va] into EDX:EAX and sets ZF=0.
#[no_mangle]
pub unsafe extern "C" fn ac_jit_lock_cmpxchg8b(c: *mut RecompCpu, mem_base: usize, va: u32) {
    let cpu = &mut *c;
    let exp = ((cpu.c_edx as u64) << 32) | (cpu.c_eax as u64);
    let new = ((cpu.c_ecx as u64) << 32) | (cpu.c_ebx as u64);
    let ptr = g2h(mem_base, va);
    let ok = if (ptr as usize & 7) == 0 {
        let a = &*(ptr as *const AtomicU64);
        match a.compare_exchange(exp, new, Ordering::SeqCst, Ordering::SeqCst) {
            Ok(_) => true,
            Err(cur) => {
                cpu.c_eax = cur as u32;
                cpu.c_edx = (cur >> 32) as u32;
                false
            }
        }
    } else {
        let cur = rd64(mem_base, va);
        if cur == exp {
            wr64(mem_base, va, new);
            true
        } else {
            cpu.c_eax = cur as u32;
            cpu.c_edx = (cur >> 32) as u32;
            false
        }
    };
    if ok {
        cpu.c_flag_k |= FLAG_ZF;
    } else {
        cpu.c_flag_k &= !FLAG_ZF;
    }
}

/// XADD (1/2/4 bytes, atomic). Returns old memory value and sets arithmetic flags in cpu.c_flag_k.
#[no_mangle]
pub unsafe extern "C" fn ac_jit_lock_xadd(
    c: *mut RecompCpu,
    mem_base: usize,
    va: u32,
    addend: u32,
    size: u32,
) -> u32 {
    let cpu = &mut *c;
    let ptr = g2h(mem_base, va);
    let old = match size {
        1 => (&*(ptr as *const AtomicU8)).fetch_add(addend as u8, Ordering::SeqCst) as u32,
        2 => {
            if (ptr as usize & 1) == 0 {
                (&*(ptr as *const AtomicU16)).fetch_add(addend as u16, Ordering::SeqCst) as u32
            } else {
                let v = rd16(mem_base, va);
                wr16(mem_base, va, v.wrapping_add(addend as u16));
                v as u32
            }
        }
        _ => {
            if (ptr as usize & 3) == 0 {
                (&*(ptr as *const AtomicU32)).fetch_add(addend, Ordering::SeqCst)
            } else {
                let v = rd32(mem_base, va);
                wr32(mem_base, va, v.wrapping_add(addend));
                v
            }
        }
    };
    let fl = add_flags(old, addend, size);
    cpu.c_flag_k = (cpu.c_flag_k & !FLAG_ARITH) | fl;
    old
}

/// Periodic yield hook on backward branches (matches `recomp_yield_hook` / `tm_machine_yield`).
/// Caller (`emit_backedge_yield`) already gates invocation to every 16,384 backedges.
#[no_mangle]
pub unsafe extern "C" fn ac_jit_yield_check(_c: *mut RecompCpu) {
    tm_machine_yield();
}

#[no_mangle]
pub unsafe extern "C" fn ac_jit_unimpl(c: *mut RecompCpu, pc: u32, mnemonic_id: u32) -> ! {
    let _ = c;
    let msg = format!("unimplemented x86 instruction mnemonic_id={mnemonic_id} at 0x{pc:08X}\0");
    ac_jit_fatal_unimpl(pc, msg.as_ptr() as *const core::ffi::c_char);
}
