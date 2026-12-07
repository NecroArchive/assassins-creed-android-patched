//! Complete x87 FPU helper engine for x86-32 guest code.
//! Operates directly on `RecompCpu.c_st_win` / `c_fp_sp` / `c_fpu_cw` / `c_flag_a` (status word)
//! and `c_flag_k` (EFLAGS for FCOMI/FUCOMI/FCMOV*).

use crate::cpu::*;
use crate::helpers::{rd16, rd32, rd64, rd8, wr16, wr32, wr64};

// Packed op_tag encoding:
// bits 0..7   = x87 op code (X87_*)
// bits 8..11  = operand width in bytes (0, 2, 4, 8, 10) or reg index for reg-reg
// bits 12..15 = st(i) index (0..7)
// bit  16     = has_memory_operand (1) vs register operand (0)
// bit  17     = dst is ST(i) rather than ST(0) (for fadd st(i), st(0) etc.)

pub const X87_FLD: u32 = 1;
pub const X87_FST: u32 = 2;
pub const X87_FSTP: u32 = 3;
pub const X87_FILD: u32 = 4;
pub const X87_FIST: u32 = 5;
pub const X87_FISTP: u32 = 6;
pub const X87_FISTTP: u32 = 7;
pub const X87_FADD: u32 = 8;
pub const X87_FADDP: u32 = 9;
pub const X87_FIADD: u32 = 10;
pub const X87_FSUB: u32 = 11;
pub const X87_FSUBP: u32 = 12;
pub const X87_FISUB: u32 = 13;
pub const X87_FSUBR: u32 = 14;
pub const X87_FSUBRP: u32 = 15;
pub const X87_FISUBR: u32 = 16;
pub const X87_FMUL: u32 = 17;
pub const X87_FMULP: u32 = 18;
pub const X87_FIMUL: u32 = 19;
pub const X87_FDIV: u32 = 20;
pub const X87_FDIVP: u32 = 21;
pub const X87_FIDIV: u32 = 22;
pub const X87_FDIVR: u32 = 23;
pub const X87_FDIVRP: u32 = 24;
pub const X87_FIDIVR: u32 = 25;
pub const X87_FCHS: u32 = 26;
pub const X87_FABS: u32 = 27;
pub const X87_FSQRT: u32 = 28;
pub const X87_FSIN: u32 = 29;
pub const X87_FCOS: u32 = 30;
pub const X87_FSINCOS: u32 = 31;
pub const X87_FPTAN: u32 = 32;
pub const X87_FPATAN: u32 = 33;
pub const X87_F2XM1: u32 = 34;
pub const X87_FYL2X: u32 = 35;
pub const X87_FYL2XP1: u32 = 36;
pub const X87_FSCALE: u32 = 37;
pub const X87_FPREM: u32 = 38;
pub const X87_FPREM1: u32 = 39;
pub const X87_FRNDINT: u32 = 40;
pub const X87_FXTRACT: u32 = 41;
pub const X87_FXCH: u32 = 42;
pub const X87_FLD_CONST: u32 = 43; // st_idx = 0:0, 1:1, 2:pi, 3:log2(10), 4:log2(e), 5:log10(2), 6:ln(2)
pub const X87_FCOM: u32 = 44;
pub const X87_FCOMP: u32 = 45;
pub const X87_FCOMPP: u32 = 46;
pub const X87_FICOM: u32 = 47;
pub const X87_FICOMP: u32 = 48;
pub const X87_FCOMI: u32 = 49;
pub const X87_FCOMIP: u32 = 50;
pub const X87_FTST: u32 = 51;
pub const X87_FXAM: u32 = 52;
pub const X87_FCMOV: u32 = 53; // width field holds cond 0..7: B,E,BE,U,NB,NE,NBE,NU
pub const X87_FNSTSW: u32 = 54;
pub const X87_FNSTCW: u32 = 55;
pub const X87_FLDCW: u32 = 56;
pub const X87_FNINIT: u32 = 57;
pub const X87_FNCLEX: u32 = 58;
pub const X87_FFREE: u32 = 59;
pub const X87_FDECSTP: u32 = 60;
pub const X87_FINCSTP: u32 = 61;
pub const X87_FNSTENV: u32 = 62;
pub const X87_FLDENV: u32 = 63;
pub const X87_FNSAVE: u32 = 64;
pub const X87_FRSTOR: u32 = 65;

pub const fn pack_x87(op: u32, width_or_sub: u32, st_idx: u32, is_mem: bool, dst_is_sti: bool) -> u32 {
    (op & 0xFF)
        | ((width_or_sub & 0xF) << 8)
        | ((st_idx & 0x7) << 12)
        | ((is_mem as u32) << 16)
        | ((dst_is_sti as u32) << 17)
}

#[inline]
fn round_by_cw(v: f64, cw: u16) -> f64 {
    match (cw >> 10) & 3 {
        0 => v.round_ties_even(),
        1 => v.floor(),
        2 => v.ceil(),
        _ => v.trunc(),
    }
}

#[inline]
fn to_i16_cw(v: f64, cw: u16, trunc: bool) -> i16 {
    let r = if trunc { v.trunc() } else { round_by_cw(v, cw) };
    if r.is_nan() || r < (i16::MIN as f64) || r > (i16::MAX as f64) {
        i16::MIN
    } else {
        r as i16
    }
}

#[inline]
fn to_i32_cw(v: f64, cw: u16, trunc: bool) -> i32 {
    let r = if trunc { v.trunc() } else { round_by_cw(v, cw) };
    if r.is_nan() || r < (i32::MIN as f64) || r > (i32::MAX as f64) {
        i32::MIN
    } else {
        r as i32
    }
}

#[inline]
fn to_i64_cw(v: f64, raw_i64: i64, cw: u16, trunc: bool) -> i64 {
    // Preserve exact 64-bit integer loaded via FILD m64 if untouched.
    if raw_i64 != 0 && (raw_i64 as f64) == v {
        return raw_i64;
    }
    let r = if trunc { v.trunc() } else { round_by_cw(v, cw) };
    if r.is_nan() || r < -9223372036854775808.0 || r >= 9223372036854775808.0 {
        i64::MIN
    } else {
        r as i64
    }
}

/// Convert 80-bit x87 extended precision (10 bytes little-endian) to f64.
unsafe fn read_f80(mem_base: usize, ea: u32) -> f64 {
    let mut b = [0u8; 10];
    for i in 0..10 {
        b[i] = rd8(mem_base, ea.wrapping_add(i as u32));
    }
    let mant = u64::from_le_bytes(b[0..8].try_into().unwrap());
    let se = u16::from_le_bytes([b[8], b[9]]);
    let sign = ((se >> 15) as u64) << 63;
    let exp = (se & 0x7FFF) as i32;
    if exp == 0 && mant == 0 {
        return f64::from_bits(sign);
    }
    if exp == 0x7FFF {
        if (mant & 0x7FFF_FFFF_FFFF_FFFF) == 0 {
            return f64::from_bits(sign | 0x7FF0_0000_0000_0000);
        }
        return f64::from_bits(sign | 0x7FF8_0000_0000_0000);
    }
    let unbiased = exp - 16383;
    let frac = (mant as f64) * (2.0f64).powi(unbiased - 63);
    if sign != 0 { -frac } else { frac }
}

/// Convert f64 to 80-bit x87 extended precision (10 bytes little-endian).
unsafe fn write_f80(mem_base: usize, ea: u32, v: f64) {
    let bits = v.to_bits();
    let sign = ((bits >> 63) as u16) << 15;
    let exp = ((bits >> 52) & 0x7FF) as i32;
    let frac = bits & 0x000F_FFFF_FFFF_FFFF;
    let (se, mant) = if exp == 0 && frac == 0 {
        (sign, 0u64)
    } else if exp == 0x7FF {
        if frac == 0 {
            (sign | 0x7FFF, 0x8000_0000_0000_0000u64)
        } else {
            (sign | 0x7FFF, 0xC000_0000_0000_0000u64 | (frac << 11))
        }
    } else if exp == 0 {
        // Subnormal f64
        let mut f = frac;
        let mut e = 1 - 1023 + 16383;
        while (f & (1u64 << 52)) == 0 {
            f <<= 1;
            e -= 1;
        }
        (sign | (e as u16), f << 11)
    } else {
        let e = (exp - 1023 + 16383) as u16;
        (sign | e, 0x8000_0000_0000_0000u64 | (frac << 11))
    };
    wr64(mem_base, ea, mant);
    wr16(mem_base, ea.wrapping_add(8), se);
}

#[inline]
unsafe fn read_mem_fp(mem_base: usize, ea: u32, width: u32) -> f64 {
    match width {
        4 => f32::from_bits(rd32(mem_base, ea)) as f64,
        8 => f64::from_bits(rd64(mem_base, ea)),
        10 => read_f80(mem_base, ea),
        _ => 0.0,
    }
}

#[inline]
unsafe fn read_mem_int(mem_base: usize, ea: u32, width: u32) -> f64 {
    match width {
        2 => (rd16(mem_base, ea) as i16) as f64,
        4 => (rd32(mem_base, ea) as i32) as f64,
        8 => (rd64(mem_base, ea) as i64) as f64,
        _ => 0.0,
    }
}

#[inline]
fn set_sw_cmp(cpu: &mut RecompCpu, a: f64, b: f64) {
    // C3=bit14, C2=bit10, C0=bit8
    let mut sw = cpu.c_flag_a & !((1 << 14) | (1 << 10) | (1 << 8));
    if a.is_nan() || b.is_nan() {
        sw |= (1 << 14) | (1 << 10) | (1 << 8);
    } else if a < b {
        sw |= 1 << 8;
    } else if a == b {
        sw |= 1 << 14;
    }
    cpu.c_flag_a = sw;
}

#[inline]
fn set_eflags_cmp(cpu: &mut RecompCpu, a: f64, b: f64) {
    let mut fl = cpu.c_flag_k & !(FLAG_ZF | FLAG_PF | FLAG_CF | FLAG_OF | FLAG_SF | FLAG_AF);
    if a.is_nan() || b.is_nan() {
        fl |= FLAG_ZF | FLAG_PF | FLAG_CF;
    } else if a < b {
        fl |= FLAG_CF;
    } else if a == b {
        fl |= FLAG_ZF;
    }
    cpu.c_flag_k = fl;
}

/// Cold slow-path helper called by inline x87 push/pop only when `c_fp_sp` approaches
/// the edges of the 256-slot sliding window (`<= 8` or `> 247`).
#[no_mangle]
pub unsafe extern "C" fn ac_jit_fp_recenter(c: *mut RecompCpu) {
    (*c).fp_ensure_window();
}

#[no_mangle]
pub unsafe extern "C" fn ac_jit_x87_op(c: *mut RecompCpu, mem_base: usize, tag: u32, ea: u32) {
    let cpu = &mut *c;
    let op = tag & 0xFF;
    let width = (tag >> 8) & 0xF;
    let sti = ((tag >> 12) & 0x7) as usize;
    let is_mem = ((tag >> 16) & 1) != 0;
    let dst_is_sti = ((tag >> 17) & 1) != 0;

    match op {
        X87_FLD => {
            let v = if is_mem {
                read_mem_fp(mem_base, ea, width)
            } else {
                cpu.st(sti)
            };
            cpu.fp_push(v);
        }
        X87_FST | X87_FSTP => {
            let v = cpu.st(0);
            if is_mem {
                match width {
                    4 => wr32(mem_base, ea, (v as f32).to_bits()),
                    8 => wr64(mem_base, ea, v.to_bits()),
                    10 => write_f80(mem_base, ea, v),
                    _ => {}
                }
            } else {
                cpu.set_st(sti, v);
            }
            if op == X87_FSTP {
                cpu.fp_pop();
            }
        }
        X87_FILD => match width {
            2 => cpu.fp_push((rd16(mem_base, ea) as i16) as f64),
            4 => cpu.fp_push((rd32(mem_base, ea) as i32) as f64),
            8 => {
                let raw = rd64(mem_base, ea) as i64;
                cpu.fp_push_i64(raw as f64, raw);
            }
            _ => {}
        },
        X87_FIST | X87_FISTP | X87_FISTTP => {
            let v = cpu.st(0);
            let raw = cpu.st_i64(0);
            let trunc = op == X87_FISTTP;
            let cw = cpu.c_fpu_cw;
            match width {
                2 => wr16(mem_base, ea, to_i16_cw(v, cw, trunc) as u16),
                4 => wr32(mem_base, ea, to_i32_cw(v, cw, trunc) as u32),
                8 => wr64(mem_base, ea, to_i64_cw(v, raw, cw, trunc) as u64),
                _ => {}
            }
            if op != X87_FIST {
                cpu.fp_pop();
            }
        }
        X87_FADD | X87_FADDP | X87_FIADD => {
            if is_mem {
                let rhs = if op == X87_FIADD {
                    read_mem_int(mem_base, ea, width)
                } else {
                    read_mem_fp(mem_base, ea, width)
                };
                let v = cpu.st(0) + rhs;
                cpu.set_st(0, v);
            } else if dst_is_sti || op == X87_FADDP {
                let v = cpu.st(sti) + cpu.st(0);
                cpu.set_st(sti, v);
                if op == X87_FADDP {
                    cpu.fp_pop();
                }
            } else {
                let v = cpu.st(0) + cpu.st(sti);
                cpu.set_st(0, v);
            }
        }
        X87_FSUB | X87_FSUBP | X87_FISUB => {
            if is_mem {
                let rhs = if op == X87_FISUB {
                    read_mem_int(mem_base, ea, width)
                } else {
                    read_mem_fp(mem_base, ea, width)
                };
                let v = cpu.st(0) - rhs;
                cpu.set_st(0, v);
            } else if dst_is_sti || op == X87_FSUBP {
                let v = cpu.st(sti) - cpu.st(0);
                cpu.set_st(sti, v);
                if op == X87_FSUBP {
                    cpu.fp_pop();
                }
            } else {
                let v = cpu.st(0) - cpu.st(sti);
                cpu.set_st(0, v);
            }
        }
        X87_FSUBR | X87_FSUBRP | X87_FISUBR => {
            if is_mem {
                let lhs = if op == X87_FISUBR {
                    read_mem_int(mem_base, ea, width)
                } else {
                    read_mem_fp(mem_base, ea, width)
                };
                let v = lhs - cpu.st(0);
                cpu.set_st(0, v);
            } else if dst_is_sti || op == X87_FSUBRP {
                let v = cpu.st(0) - cpu.st(sti);
                cpu.set_st(sti, v);
                if op == X87_FSUBRP {
                    cpu.fp_pop();
                }
            } else {
                let v = cpu.st(sti) - cpu.st(0);
                cpu.set_st(0, v);
            }
        }
        X87_FMUL | X87_FMULP | X87_FIMUL => {
            if is_mem {
                let rhs = if op == X87_FIMUL {
                    read_mem_int(mem_base, ea, width)
                } else {
                    read_mem_fp(mem_base, ea, width)
                };
                let v = cpu.st(0) * rhs;
                cpu.set_st(0, v);
            } else if dst_is_sti || op == X87_FMULP {
                let v = cpu.st(sti) * cpu.st(0);
                cpu.set_st(sti, v);
                if op == X87_FMULP {
                    cpu.fp_pop();
                }
            } else {
                let v = cpu.st(0) * cpu.st(sti);
                cpu.set_st(0, v);
            }
        }
        X87_FDIV | X87_FDIVP | X87_FIDIV => {
            if is_mem {
                let rhs = if op == X87_FIDIV {
                    read_mem_int(mem_base, ea, width)
                } else {
                    read_mem_fp(mem_base, ea, width)
                };
                let v = cpu.st(0) / rhs;
                cpu.set_st(0, v);
            } else if dst_is_sti || op == X87_FDIVP {
                let v = cpu.st(sti) / cpu.st(0);
                cpu.set_st(sti, v);
                if op == X87_FDIVP {
                    cpu.fp_pop();
                }
            } else {
                let v = cpu.st(0) / cpu.st(sti);
                cpu.set_st(0, v);
            }
        }
        X87_FDIVR | X87_FDIVRP | X87_FIDIVR => {
            if is_mem {
                let lhs = if op == X87_FIDIVR {
                    read_mem_int(mem_base, ea, width)
                } else {
                    read_mem_fp(mem_base, ea, width)
                };
                let v = lhs / cpu.st(0);
                cpu.set_st(0, v);
            } else if dst_is_sti || op == X87_FDIVRP {
                let v = cpu.st(0) / cpu.st(sti);
                cpu.set_st(sti, v);
                if op == X87_FDIVRP {
                    cpu.fp_pop();
                }
            } else {
                let v = cpu.st(sti) / cpu.st(0);
                cpu.set_st(0, v);
            }
        }
        X87_FCHS => {
            let v = -cpu.st(0);
            cpu.set_st(0, v);
        }
        X87_FABS => {
            let v = cpu.st(0).abs();
            cpu.set_st(0, v);
        }
        X87_FSQRT => {
            let v = cpu.st(0).sqrt();
            cpu.set_st(0, v);
        }
        X87_FSIN => {
            let v = cpu.st(0).sin();
            cpu.set_st(0, v);
            cpu.c_flag_a &= !(1 << 10);
        }
        X87_FCOS => {
            let v = cpu.st(0).cos();
            cpu.set_st(0, v);
            cpu.c_flag_a &= !(1 << 10);
        }
        X87_FSINCOS => {
            let a = cpu.st(0);
            cpu.set_st(0, a.sin());
            cpu.fp_push(a.cos());
            cpu.c_flag_a &= !(1 << 10);
        }
        X87_FPTAN => {
            let a = cpu.st(0);
            cpu.set_st(0, a.tan());
            cpu.fp_push(1.0);
            cpu.c_flag_a &= !(1 << 10);
        }
        X87_FPATAN => {
            let x = cpu.fp_pop();
            let y = cpu.st(0);
            cpu.set_st(0, y.atan2(x));
        }
        X87_F2XM1 => {
            let v = cpu.st(0).exp2() - 1.0;
            cpu.set_st(0, v);
        }
        X87_FYL2X => {
            let x = cpu.fp_pop();
            let y = cpu.st(0);
            cpu.set_st(0, y * x.log2());
        }
        X87_FYL2XP1 => {
            let x = cpu.fp_pop();
            let y = cpu.st(0);
            cpu.set_st(0, y * (x + 1.0).log2());
        }
        X87_FSCALE => {
            let s_f = cpu.st(1);
            let v = if s_f.is_nan() {
                s_f
            } else {
                cpu.st(0) * 2.0f64.powi(s_f.trunc() as i32)
            };
            cpu.set_st(0, v);
        }
        X87_FPREM | X87_FPREM1 => {
            let a = cpu.st(0);
            let b = cpu.st(1);
            let q = if op == X87_FPREM {
                (a / b).trunc()
            } else {
                (a / b).round_ties_even()
            };
            let rem = a - q * b;
            cpu.set_st(0, rem);
            let qi = q as i64;
            let mut sw = cpu.c_flag_a & !((1 << 14) | (1 << 10) | (1 << 9) | (1 << 8));
            if (qi & 1) != 0 { sw |= 1 << 9; }  // C1 = Q0
            if (qi & 2) != 0 { sw |= 1 << 14; } // C3 = Q1
            if (qi & 4) != 0 { sw |= 1 << 8; }  // C0 = Q2
            cpu.c_flag_a = sw;
        }
        X87_FRNDINT => {
            let v = round_by_cw(cpu.st(0), cpu.c_fpu_cw);
            cpu.set_st(0, v);
        }
        X87_FXTRACT => {
            let v = cpu.st(0);
            if v == 0.0 {
                cpu.set_st(0, f64::NEG_INFINITY);
                cpu.fp_push(v);
            } else {
                let e = v.abs().log2().floor();
                let sig = v / 2.0f64.powi(e as i32);
                cpu.set_st(0, e);
                cpu.fp_push(sig);
            }
        }
        X87_FXCH => {
            let a = cpu.st(0);
            let b = cpu.st(sti);
            cpu.set_st(0, b);
            cpu.set_st(sti, a);
        }
        X87_FLD_CONST => {
            let v = match sti {
                0 => 0.0f64,
                1 => 1.0f64,
                2 => core::f64::consts::PI,
                3 => core::f64::consts::LOG2_10,
                4 => core::f64::consts::LOG2_E,
                5 => core::f64::consts::LOG10_2,
                _ => core::f64::consts::LN_2,
            };
            cpu.fp_push(v);
        }
        X87_FCOM | X87_FCOMP | X87_FCOMPP | X87_FICOM | X87_FICOMP => {
            let a = cpu.st(0);
            let b = if is_mem {
                if op == X87_FICOM || op == X87_FICOMP {
                    read_mem_int(mem_base, ea, width)
                } else {
                    read_mem_fp(mem_base, ea, width)
                }
            } else {
                cpu.st(sti)
            };
            set_sw_cmp(cpu, a, b);
            if op == X87_FCOMP || op == X87_FICOMP {
                cpu.fp_pop();
            } else if op == X87_FCOMPP {
                cpu.fp_pop();
                cpu.fp_pop();
            }
        }
        X87_FCOMI | X87_FCOMIP => {
            let a = cpu.st(0);
            let b = cpu.st(sti);
            set_eflags_cmp(cpu, a, b);
            if op == X87_FCOMIP {
                cpu.fp_pop();
            }
        }
        X87_FTST => {
            let a = cpu.st(0);
            set_sw_cmp(cpu, a, 0.0);
        }
        X87_FXAM => {
            let a = cpu.st(0);
            let mut sw = cpu.c_flag_a & !((1 << 14) | (1 << 10) | (1 << 9) | (1 << 8));
            if a.is_sign_negative() {
                sw |= 1 << 9; // C1
            }
            if a.is_nan() {
                sw |= 1 << 8; // C0=1
            } else if a.is_infinite() {
                sw |= (1 << 8) | (1 << 10); // C0=1, C2=1
            } else if a == 0.0 {
                sw |= 1 << 14; // C3=1
            } else if a.is_subnormal() {
                sw |= (1 << 14) | (1 << 10); // C3=1, C2=1
            } else {
                sw |= 1 << 10; // Normal: C2=1
            }
            cpu.c_flag_a = sw;
        }
        X87_FCMOV => {
            let fl = cpu.c_flag_k;
            let cf = (fl & FLAG_CF) != 0;
            let zf = (fl & FLAG_ZF) != 0;
            let pf = (fl & FLAG_PF) != 0;
            let take = match width {
                0 => cf,          // FCMOVB
                1 => zf,          // FCMOVE
                2 => cf || zf,    // FCMOVBE
                3 => pf,          // FCMOVU
                4 => !cf,         // FCMOVNB
                5 => !zf,         // FCMOVNE
                6 => !cf && !zf,  // FCMOVNBE
                _ => !pf,         // FCMOVNU
            };
            if take {
                let v = cpu.st(sti);
                cpu.set_st(0, v);
            }
        }
        X87_FNSTSW => {
            let top = ((cpu.c_fp_sp & 7) as u32) << 11;
            let sw = ((cpu.c_flag_a & !(7 << 11)) | top) as u16;
            if is_mem {
                wr16(mem_base, ea, sw);
            } else {
                cpu.c_eax = (cpu.c_eax & 0xFFFF_0000) | (sw as u32);
            }
        }
        X87_FNSTCW => {
            wr16(mem_base, ea, cpu.c_fpu_cw);
        }
        X87_FLDCW => {
            cpu.c_fpu_cw = rd16(mem_base, ea);
        }
        X87_FNINIT => {
            cpu.c_fpu_cw = 0x037F;
            cpu.c_flag_a = 0;
            cpu.c_fp_sp = RECOMP_X87_SLOTS as i32 / 2;
            cpu.c_fp_top = 0;
        }
        X87_FNCLEX => {
            cpu.c_flag_a &= 0xFF00;
        }
        X87_FFREE => {}
        X87_FDECSTP => {
            cpu.c_fp_sp -= 1;
            cpu.fp_ensure_window();
            cpu.c_fp_top = (RECOMP_X87_SLOTS as i32 / 2) - cpu.c_fp_sp;
        }
        X87_FINCSTP => {
            cpu.c_fp_sp += 1;
            cpu.fp_ensure_window();
            cpu.c_fp_top = (RECOMP_X87_SLOTS as i32 / 2) - cpu.c_fp_sp;
        }
        X87_FNSTENV | X87_FNSAVE => {
            wr32(mem_base, ea, cpu.c_fpu_cw as u32);
            let top = ((cpu.c_fp_sp & 7) as u32) << 11;
            let sw = (cpu.c_flag_a & !(7 << 11)) | top;
            wr32(mem_base, ea.wrapping_add(4), sw);
            wr32(mem_base, ea.wrapping_add(8), 0xFFFF);
            wr32(mem_base, ea.wrapping_add(12), 0);
            wr32(mem_base, ea.wrapping_add(16), 0);
            wr32(mem_base, ea.wrapping_add(20), 0);
            wr32(mem_base, ea.wrapping_add(24), 0);
            if op == X87_FNSAVE {
                for i in 0..8 {
                    write_f80(mem_base, ea.wrapping_add(28 + (i as u32) * 10), cpu.st(i));
                }
                cpu.c_fpu_cw = 0x037F;
                cpu.c_flag_a = 0;
            }
        }
        X87_FLDENV | X87_FRSTOR => {
            cpu.c_fpu_cw = rd16(mem_base, ea);
            cpu.c_flag_a = rd16(mem_base, ea.wrapping_add(4)) as u32;
            if op == X87_FRSTOR {
                for i in 0..8 {
                    let v = read_f80(mem_base, ea.wrapping_add(28 + (i as u32) * 10));
                    cpu.set_st(i, v);
                }
            }
        }
        _ => {}
    }
}
