//! Exact C-ABI layout matching `recomp_cpu_t` in `third_party/pcrecomp/runtime/recomp32/recomp_types.h`
//! when built with `RECOMP_CPU_STRUCT` and `RECOMP_X87_WINDOW`. Zero copyrighted game bytes.

use core::ffi::c_void;

pub const RECOMP_X87_SLOTS: usize = 256;
pub const ICALL_TRACE_SIZE: usize = 128;

// Standard x86 EFLAGS bit positions (stored in `RecompCpu.c_flag_k` in Lazy JIT mode).
pub const FLAG_CF: u32 = 1 << 0;
pub const FLAG_PF: u32 = 1 << 2;
pub const FLAG_AF: u32 = 1 << 4;
pub const FLAG_ZF: u32 = 1 << 6;
pub const FLAG_SF: u32 = 1 << 7;
pub const FLAG_DF: u32 = 1 << 10;
pub const FLAG_OF: u32 = 1 << 11;
pub const FLAG_ARITH: u32 = FLAG_CF | FLAG_PF | FLAG_AF | FLAG_ZF | FLAG_SF | FLAG_OF;

/// Compiled JIT function ABI:
/// - `cpu`: per-thread `recomp_cpu_t*`
/// - `mem_base`: base of the 4 GiB flat guest address space (`g_mem_base`)
/// - returns the next guest VA to execute (on `RET`, the popped return address; on
///   external tail jump / indirect jump, the jump target VA).
pub type AcJitFn = unsafe extern "C" fn(cpu: *mut RecompCpu, mem_base: usize) -> u32;

/// Guest register file matching `recomp_cpu_t` byte-for-byte on 64-bit targets.
/// Note: in `recomp_cpu_t`, the GPR order is:
///   0: eax, 1: ecx, 2: edx, 3: esp, 4: ebx, 5: esi, 6: edi, 7: ebp
/// (NOT the standard x86 ModRM order eax,ecx,edx,ebx,esp,ebp,esi,edi!).
/// We store GPR offsets via `GPR_OFFSETS[x86_idx]` so ModRM index 0..7 maps cleanly.
#[repr(C, align(16))]
pub struct RecompCpu {
    pub c_eax: u32,
    pub c_ecx: u32,
    pub c_edx: u32,
    pub c_esp: u32,
    pub c_ebx: u32,
    pub c_esi: u32,
    pub c_edi: u32,
    pub c_ebp: u32,
    /// In Lazy JIT mode: packed x86 EFLAGS (`CF|PF|AF|ZF|SF|DF|OF`).
    pub c_flag_k: u32,
    /// In Lazy JIT mode: x87 FPU status word (`C0..C3`, TOP bits overlaid on read).
    pub c_flag_a: u32,
    pub c_flag_b: u32,
    pub c_flag_cf: u32,
    pub c_cur_func: u32,
    pub c_fs_base: u32,
    pub c_gs_base: u32,
    pub c_mxcsr: u32,
    pub c_icall_trace_idx: u32,
    pub c_icall_count: u32,
    pub c_backedges: u32,
    pub c_fp_sp: i32,
    pub c_fp_top: i32,
    pub c_fpu_cw: u16,
    pub _pad0: u16,
    pub c_mm: [u64; 8],
    pub _pad1: u64,
    pub c_xmm: [[u8; 16]; 8],
    pub c_icall_trace: [u32; ICALL_TRACE_SIZE],
    pub c_icall_from: [u32; ICALL_TRACE_SIZE],
    pub c_host: [*mut c_void; 4],
    pub c_st_win: [f64; RECOMP_X87_SLOTS],
    pub c_st_i64_win: [i64; RECOMP_X87_SLOTS],
}

/// Byte offsets of the 8 x86 GPRs in standard ModRM index order:
/// 0=EAX, 1=ECX, 2=EDX, 3=EBX, 4=ESP, 5=EBP, 6=ESI, 7=EDI.
pub const GPR_OFFSETS: [i32; 8] = [
    0,  // EAX -> c_eax
    4,  // ECX -> c_ecx
    8,  // EDX -> c_edx
    16, // EBX -> c_ebx
    12, // ESP -> c_esp
    28, // EBP -> c_ebp
    20, // ESI -> c_esi
    24, // EDI -> c_edi
];

pub const OFF_EFLAGS: i32 = 32; // c_flag_k
pub const OFF_FPU_SW: i32 = 36; // c_flag_a
pub const OFF_CUR_FUNC: i32 = 48;
pub const OFF_FS_BASE: i32 = 52;
pub const OFF_GS_BASE: i32 = 56;
pub const OFF_MXCSR: i32 = 60;
pub const OFF_FP_SP: i32 = 76;
pub const OFF_FP_TOP: i32 = 80;
pub const OFF_FPU_CW: i32 = 84;
pub const OFF_MM: i32 = 88;
pub const OFF_XMM: i32 = 160;
pub const OFF_ST_WIN: i32 = 1344;
pub const OFF_ST_I64_WIN: i32 = 3392;

impl RecompCpu {
    #[inline(always)]
    pub fn gpr(&self, idx: usize) -> u32 {
        match idx {
            0 => self.c_eax,
            1 => self.c_ecx,
            2 => self.c_edx,
            3 => self.c_ebx,
            4 => self.c_esp,
            5 => self.c_ebp,
            6 => self.c_esi,
            7 => self.c_edi,
            _ => 0,
        }
    }

    #[inline(always)]
    pub fn set_gpr(&mut self, idx: usize, val: u32) {
        match idx {
            0 => self.c_eax = val,
            1 => self.c_ecx = val,
            2 => self.c_edx = val,
            3 => self.c_ebx = val,
            4 => self.c_esp = val,
            5 => self.c_ebp = val,
            6 => self.c_esi = val,
            7 => self.c_edi = val,
            _ => {}
        }
    }

    #[inline(always)]
    pub fn fp_ensure_window(&mut self) {
        if self.c_fp_sp <= 8 || self.c_fp_sp > (RECOMP_X87_SLOTS as i32 - 9) {
            let from = self.c_fp_sp.clamp(0, RECOMP_X87_SLOTS as i32 - 8) as usize;
            let to = (((RECOMP_X87_SLOTS as i32 / 2 - 4) & !7) | (self.c_fp_sp & 7)) as usize;
            self.c_st_win.copy_within(from..from + 8, to);
            self.c_st_i64_win.copy_within(from..from + 8, to);
            self.c_fp_sp = to as i32;
        }
    }

    #[inline(always)]
    pub fn fp_push(&mut self, val: f64) {
        self.fp_ensure_window();
        self.c_fp_sp -= 1;
        let sp = self.c_fp_sp as usize;
        self.c_st_win[sp] = val;
        self.c_st_i64_win[sp] = 0;
        self.c_fp_top = (RECOMP_X87_SLOTS as i32 / 2) - self.c_fp_sp;
    }

    #[inline(always)]
    pub fn fp_push_i64(&mut self, val: f64, raw: i64) {
        self.fp_ensure_window();
        self.c_fp_sp -= 1;
        let sp = self.c_fp_sp as usize;
        self.c_st_win[sp] = val;
        self.c_st_i64_win[sp] = raw;
        self.c_fp_top = (RECOMP_X87_SLOTS as i32 / 2) - self.c_fp_sp;
    }

    #[inline(always)]
    pub fn fp_pop(&mut self) -> f64 {
        let sp = self.c_fp_sp as usize;
        let v = self.c_st_win[sp];
        self.c_fp_sp += 1;
        self.fp_ensure_window();
        self.c_fp_top = (RECOMP_X87_SLOTS as i32 / 2) - self.c_fp_sp;
        v
    }

    #[inline(always)]
    pub fn st(&self, i: usize) -> f64 {
        self.c_st_win[(self.c_fp_sp as usize).wrapping_add(i) & (RECOMP_X87_SLOTS - 1)]
    }

    #[inline(always)]
    pub fn set_st(&mut self, i: usize, v: f64) {
        let idx = (self.c_fp_sp as usize).wrapping_add(i) & (RECOMP_X87_SLOTS - 1);
        self.c_st_win[idx] = v;
        self.c_st_i64_win[idx] = 0;
    }

    #[inline(always)]
    pub fn st_i64(&self, i: usize) -> i64 {
        self.c_st_i64_win[(self.c_fp_sp as usize).wrapping_add(i) & (RECOMP_X87_SLOTS - 1)]
    }
}

// Compile-time layout verification against C `recomp_cpu_t` (x86-64 & arm64).
const _: () = {
    assert!(core::mem::size_of::<RecompCpu>() == 5440);
    assert!(core::mem::offset_of!(RecompCpu, c_eax) == 0);
    assert!(core::mem::offset_of!(RecompCpu, c_ecx) == 4);
    assert!(core::mem::offset_of!(RecompCpu, c_edx) == 8);
    assert!(core::mem::offset_of!(RecompCpu, c_esp) == 12);
    assert!(core::mem::offset_of!(RecompCpu, c_ebx) == 16);
    assert!(core::mem::offset_of!(RecompCpu, c_esi) == 20);
    assert!(core::mem::offset_of!(RecompCpu, c_edi) == 24);
    assert!(core::mem::offset_of!(RecompCpu, c_ebp) == 28);
    assert!(core::mem::offset_of!(RecompCpu, c_flag_k) == 32);
    assert!(core::mem::offset_of!(RecompCpu, c_flag_a) == 36);
    assert!(core::mem::offset_of!(RecompCpu, c_cur_func) == 48);
    assert!(core::mem::offset_of!(RecompCpu, c_fs_base) == 52);
    assert!(core::mem::offset_of!(RecompCpu, c_gs_base) == 56);
    assert!(core::mem::offset_of!(RecompCpu, c_mxcsr) == 60);
    assert!(core::mem::offset_of!(RecompCpu, c_fp_sp) == 76);
    assert!(core::mem::offset_of!(RecompCpu, c_fp_top) == 80);
    assert!(core::mem::offset_of!(RecompCpu, c_fpu_cw) == 84);
    assert!(core::mem::offset_of!(RecompCpu, c_mm) == 88);
    assert!(core::mem::offset_of!(RecompCpu, c_xmm) == 160);
    assert!(core::mem::offset_of!(RecompCpu, c_host) == 1312);
    assert!(core::mem::offset_of!(RecompCpu, c_st_win) == 1344);
    assert!(core::mem::offset_of!(RecompCpu, c_st_i64_win) == 3392);
};
