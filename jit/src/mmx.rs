//! MMX (64-bit `c_mm[0..8]`) and auxiliary SSE/SSE2 helper ops.
//! Hot SSE/SSE2 packed & scalar ops are lowered directly into Cranelift IR/NEON in `lower_sse.rs`;
//! rare or intricate packed ops (MMX, pack/unpack/pmaddwd/psadbw/pavg/pmovmskb/etc.) execute here.

use crate::cpu::*;
use crate::helpers::{rd16, rd32, rd64, wr16, wr32, wr64, wr8};

// MMX op tags (low 8 bits = op, bits 8..11 = dst, bits 12..15 = src, bit 16 = src_is_mem,
// bits 17..20 = dst_is_mem/extra, bits 24..31 = imm8)
pub const MMX_EMMS: u32 = 0;
pub const MMX_MOVD_TO_MM: u32 = 1;
pub const MMX_MOVD_FROM_MM: u32 = 2;
pub const MMX_MOVQ_LOAD: u32 = 3;
pub const MMX_MOVQ_STORE: u32 = 4;
pub const MMX_PADDB: u32 = 5;
pub const MMX_PADDW: u32 = 6;
pub const MMX_PADDD: u32 = 7;
pub const MMX_PADDQ: u32 = 8;
pub const MMX_PADDSB: u32 = 9;
pub const MMX_PADDSW: u32 = 10;
pub const MMX_PADDUSB: u32 = 11;
pub const MMX_PADDUSW: u32 = 12;
pub const MMX_PSUBB: u32 = 13;
pub const MMX_PSUBW: u32 = 14;
pub const MMX_PSUBD: u32 = 15;
pub const MMX_PSUBQ: u32 = 16;
pub const MMX_PSUBSB: u32 = 17;
pub const MMX_PSUBSW: u32 = 18;
pub const MMX_PSUBUSB: u32 = 19;
pub const MMX_PSUBUSW: u32 = 20;
pub const MMX_PMULLW: u32 = 21;
pub const MMX_PMULHW: u32 = 22;
pub const MMX_PMULHUW: u32 = 23;
pub const MMX_PMULUDQ: u32 = 24;
pub const MMX_PMADDWD: u32 = 25;
pub const MMX_PAND: u32 = 26;
pub const MMX_PANDN: u32 = 27;
pub const MMX_POR: u32 = 28;
pub const MMX_PXOR: u32 = 29;
pub const MMX_PSLLW: u32 = 30;
pub const MMX_PSLLD: u32 = 31;
pub const MMX_PSLLQ: u32 = 32;
pub const MMX_PSRLW: u32 = 33;
pub const MMX_PSRLD: u32 = 34;
pub const MMX_PSRLQ: u32 = 35;
pub const MMX_PSRAW: u32 = 36;
pub const MMX_PSRAD: u32 = 37;
pub const MMX_PCMPEQB: u32 = 38;
pub const MMX_PCMPEQW: u32 = 39;
pub const MMX_PCMPEQD: u32 = 40;
pub const MMX_PCMPGTB: u32 = 41;
pub const MMX_PCMPGTW: u32 = 42;
pub const MMX_PCMPGTD: u32 = 43;
pub const MMX_PUNPCKLBW: u32 = 44;
pub const MMX_PUNPCKHBW: u32 = 45;
pub const MMX_PUNPCKLWD: u32 = 46;
pub const MMX_PUNPCKHWD: u32 = 47;
pub const MMX_PUNPCKLDQ: u32 = 48;
pub const MMX_PUNPCKHDQ: u32 = 49;
pub const MMX_PACKSSWB: u32 = 50;
pub const MMX_PACKSSDW: u32 = 51;
pub const MMX_PACKUSWB: u32 = 52;
pub const MMX_PSHUFW: u32 = 53;
pub const MMX_PAVGB: u32 = 54;
pub const MMX_PAVGW: u32 = 55;
pub const MMX_PMINSW: u32 = 56;
pub const MMX_PMAXSW: u32 = 57;
pub const MMX_PMINUB: u32 = 58;
pub const MMX_PMAXUB: u32 = 59;
pub const MMX_PMOVMSKB: u32 = 60;
pub const MMX_PINSRW: u32 = 61;
pub const MMX_PEXTRW: u32 = 62;
pub const MMX_PSADBW: u32 = 63;
pub const MMX_MASKMOVQ: u32 = 64;
pub const MMX_MOVDQ2Q: u32 = 65;
pub const MMX_MOVQ2DQ: u32 = 66;
pub const MMX_CVTPI2PS: u32 = 67;
pub const MMX_CVTPS2PI: u32 = 68;
pub const MMX_CVTTPS2PI: u32 = 69;

pub const fn pack_mmx(op: u32, dst: u32, src: u32, src_is_mem: bool, src_is_imm: bool, imm: u8) -> u32 {
    (op & 0xFF)
        | ((dst & 0x7) << 8)
        | ((src & 0x7) << 12)
        | ((src_is_mem as u32) << 16)
        | ((src_is_imm as u32) << 17)
        | ((imm as u32) << 24)
}

#[inline]
fn sat_i8(v: i32) -> i8 {
    v.clamp(i8::MIN as i32, i8::MAX as i32) as i8
}
#[inline]
fn sat_u8(v: i32) -> u8 {
    v.clamp(0, 255) as u8
}
#[inline]
fn sat_i16(v: i32) -> i16 {
    v.clamp(i16::MIN as i32, i16::MAX as i32) as i16
}

#[no_mangle]
pub unsafe extern "C" fn ac_jit_mmx_op(c: *mut RecompCpu, mem_base: usize, tag: u32, ea: u32) {
    let cpu = &mut *c;
    let op = tag & 0xFF;
    let dst = ((tag >> 8) & 0x7) as usize;
    let src = ((tag >> 12) & 0x7) as usize;
    let src_is_mem = ((tag >> 16) & 1) != 0;
    let src_is_imm = ((tag >> 17) & 1) != 0;
    let imm = ((tag >> 24) & 0xFF) as u8;

    let rhs: u64 = if src_is_mem {
        rd64(mem_base, ea)
    } else if src_is_imm {
        imm as u64
    } else {
        cpu.c_mm[src]
    };
    let lhs: u64 = cpu.c_mm[dst];

    match op {
        MMX_EMMS => {}
        MMX_MOVD_TO_MM => {
            let v = if src_is_mem { rd32(mem_base, ea) } else { cpu.gpr(src) };
            cpu.c_mm[dst] = v as u64;
        }
        MMX_MOVD_FROM_MM => {
            let v = cpu.c_mm[src] as u32;
            if src_is_mem {
                wr32(mem_base, ea, v);
            } else {
                cpu.set_gpr(dst, v);
            }
        }
        MMX_MOVQ_LOAD => {
            cpu.c_mm[dst] = rhs;
        }
        MMX_MOVQ_STORE => {
            wr64(mem_base, ea, cpu.c_mm[src]);
        }
        MMX_MOVDQ2Q => {
            cpu.c_mm[dst] = u64::from_le_bytes(cpu.c_xmm[src][0..8].try_into().unwrap());
        }
        MMX_MOVQ2DQ => {
            cpu.c_xmm[dst][0..8].copy_from_slice(&cpu.c_mm[src].to_le_bytes());
            cpu.c_xmm[dst][8..16].fill(0);
        }
        MMX_PAND => cpu.c_mm[dst] = lhs & rhs,
        MMX_PANDN => cpu.c_mm[dst] = (!lhs) & rhs,
        MMX_POR => cpu.c_mm[dst] = lhs | rhs,
        MMX_PXOR => cpu.c_mm[dst] = lhs ^ rhs,
        MMX_PADDQ => cpu.c_mm[dst] = lhs.wrapping_add(rhs),
        MMX_PSUBQ => cpu.c_mm[dst] = lhs.wrapping_sub(rhs),
        MMX_PADDB | MMX_PSUBB | MMX_PADDSB | MMX_PSUBSB | MMX_PADDUSB | MMX_PSUBUSB
        | MMX_PCMPEQB | MMX_PCMPGTB | MMX_PAVGB | MMX_PMINUB | MMX_PMAXUB => {
            let a = lhs.to_le_bytes();
            let b = rhs.to_le_bytes();
            let mut out = [0u8; 8];
            for i in 0..8 {
                out[i] = match op {
                    MMX_PADDB => a[i].wrapping_add(b[i]),
                    MMX_PSUBB => a[i].wrapping_sub(b[i]),
                    MMX_PADDSB => sat_i8((a[i] as i8 as i32) + (b[i] as i8 as i32)) as u8,
                    MMX_PSUBSB => sat_i8((a[i] as i8 as i32) - (b[i] as i8 as i32)) as u8,
                    MMX_PADDUSB => a[i].saturating_add(b[i]),
                    MMX_PSUBUSB => a[i].saturating_sub(b[i]),
                    MMX_PCMPEQB => if a[i] == b[i] { 0xFF } else { 0 },
                    MMX_PCMPGTB => if (a[i] as i8) > (b[i] as i8) { 0xFF } else { 0 },
                    MMX_PAVGB => (((a[i] as u16) + (b[i] as u16) + 1) >> 1) as u8,
                    MMX_PMINUB => a[i].min(b[i]),
                    _ => a[i].max(b[i]),
                };
            }
            cpu.c_mm[dst] = u64::from_le_bytes(out);
        }
        MMX_PADDW | MMX_PSUBW | MMX_PADDSW | MMX_PSUBSW | MMX_PADDUSW | MMX_PSUBUSW
        | MMX_PMULLW | MMX_PMULHW | MMX_PMULHUW | MMX_PCMPEQW | MMX_PCMPGTW | MMX_PAVGW
        | MMX_PMINSW | MMX_PMAXSW => {
            let mut out = [0u8; 8];
            for i in 0..4 {
                let a = ((lhs >> (i * 16)) & 0xFFFF) as u16;
                let b = ((rhs >> (i * 16)) & 0xFFFF) as u16;
                let r: u16 = match op {
                    MMX_PADDW => a.wrapping_add(b),
                    MMX_PSUBW => a.wrapping_sub(b),
                    MMX_PADDSW => sat_i16((a as i16 as i32) + (b as i16 as i32)) as u16,
                    MMX_PSUBSW => sat_i16((a as i16 as i32) - (b as i16 as i32)) as u16,
                    MMX_PADDUSW => a.saturating_add(b),
                    MMX_PSUBUSW => a.saturating_sub(b),
                    MMX_PMULLW => a.wrapping_mul(b),
                    MMX_PMULHW => (((a as i16 as i32) * (b as i16 as i32)) >> 16) as u16,
                    MMX_PMULHUW => (((a as u32) * (b as u32)) >> 16) as u16,
                    MMX_PCMPEQW => if a == b { 0xFFFF } else { 0 },
                    MMX_PCMPGTW => if (a as i16) > (b as i16) { 0xFFFF } else { 0 },
                    MMX_PAVGW => (((a as u32) + (b as u32) + 1) >> 1) as u16,
                    MMX_PMINSW => (a as i16).min(b as i16) as u16,
                    _ => (a as i16).max(b as i16) as u16,
                };
                out[i * 2..i * 2 + 2].copy_from_slice(&r.to_le_bytes());
            }
            cpu.c_mm[dst] = u64::from_le_bytes(out);
        }
        MMX_PADDD | MMX_PSUBD | MMX_PCMPEQD | MMX_PCMPGTD => {
            let mut out = [0u8; 8];
            for i in 0..2 {
                let a = ((lhs >> (i * 32)) & 0xFFFF_FFFF) as u32;
                let b = ((rhs >> (i * 32)) & 0xFFFF_FFFF) as u32;
                let r = match op {
                    MMX_PADDD => a.wrapping_add(b),
                    MMX_PSUBD => a.wrapping_sub(b),
                    MMX_PCMPEQD => if a == b { 0xFFFF_FFFF } else { 0 },
                    _ => if (a as i32) > (b as i32) { 0xFFFF_FFFF } else { 0 },
                };
                out[i * 4..i * 4 + 4].copy_from_slice(&r.to_le_bytes());
            }
            cpu.c_mm[dst] = u64::from_le_bytes(out);
        }
        MMX_PMULUDQ => {
            cpu.c_mm[dst] = ((lhs as u32) as u64) * ((rhs as u32) as u64);
        }
        MMX_PMADDWD => {
            let a0 = (lhs & 0xFFFF) as i16 as i32;
            let a1 = ((lhs >> 16) & 0xFFFF) as i16 as i32;
            let a2 = ((lhs >> 32) & 0xFFFF) as i16 as i32;
            let a3 = ((lhs >> 48) & 0xFFFF) as i16 as i32;
            let b0 = (rhs & 0xFFFF) as i16 as i32;
            let b1 = ((rhs >> 16) & 0xFFFF) as i16 as i32;
            let b2 = ((rhs >> 32) & 0xFFFF) as i16 as i32;
            let b3 = ((rhs >> 48) & 0xFFFF) as i16 as i32;
            let r0 = a0.wrapping_mul(b0).wrapping_add(a1.wrapping_mul(b1)) as u32;
            let r1 = a2.wrapping_mul(b2).wrapping_add(a3.wrapping_mul(b3)) as u32;
            cpu.c_mm[dst] = (r0 as u64) | ((r1 as u64) << 32);
        }
        MMX_PSLLW | MMX_PSRLW | MMX_PSRAW => {
            let cnt = rhs;
            let mut out = 0u64;
            for i in 0..4 {
                let a = ((lhs >> (i * 16)) & 0xFFFF) as u16;
                let r: u16 = match op {
                    MMX_PSLLW => if cnt >= 16 { 0 } else { a << cnt },
                    MMX_PSRLW => if cnt >= 16 { 0 } else { a >> cnt },
                    _ => ((a as i16) >> cnt.min(15)) as u16,
                };
                out |= (r as u64) << (i * 16);
            }
            cpu.c_mm[dst] = out;
        }
        MMX_PSLLD | MMX_PSRLD | MMX_PSRAD => {
            let cnt = rhs;
            let mut out = 0u64;
            for i in 0..2 {
                let a = ((lhs >> (i * 32)) & 0xFFFF_FFFF) as u32;
                let r: u32 = match op {
                    MMX_PSLLD => if cnt >= 32 { 0 } else { a << cnt },
                    MMX_PSRLD => if cnt >= 32 { 0 } else { a >> cnt },
                    _ => ((a as i32) >> cnt.min(31)) as u32,
                };
                out |= (r as u64) << (i * 32);
            }
            cpu.c_mm[dst] = out;
        }
        MMX_PSLLQ => cpu.c_mm[dst] = if rhs >= 64 { 0 } else { lhs << rhs },
        MMX_PSRLQ => cpu.c_mm[dst] = if rhs >= 64 { 0 } else { lhs >> rhs },
        MMX_PUNPCKLBW | MMX_PUNPCKHBW => {
            let a = lhs.to_le_bytes();
            let b = rhs.to_le_bytes();
            let off = if op == MMX_PUNPCKHBW { 4 } else { 0 };
            let mut out = [0u8; 8];
            for i in 0..4 {
                out[i * 2] = a[off + i];
                out[i * 2 + 1] = b[off + i];
            }
            cpu.c_mm[dst] = u64::from_le_bytes(out);
        }
        MMX_PUNPCKLWD | MMX_PUNPCKHWD => {
            let off = if op == MMX_PUNPCKHWD { 2 } else { 0 };
            let mut out = 0u64;
            for i in 0..2 {
                let aw = (lhs >> ((off + i) * 16)) & 0xFFFF;
                let bw = (rhs >> ((off + i) * 16)) & 0xFFFF;
                out |= (aw << (i * 32)) | (bw << (i * 32 + 16));
            }
            cpu.c_mm[dst] = out;
        }
        MMX_PUNPCKLDQ => cpu.c_mm[dst] = (lhs & 0xFFFF_FFFF) | ((rhs & 0xFFFF_FFFF) << 32),
        MMX_PUNPCKHDQ => cpu.c_mm[dst] = (lhs >> 32) | (rhs & 0xFFFF_FFFF_0000_0000),
        MMX_PACKSSWB | MMX_PACKUSWB => {
            let mut out = [0u8; 8];
            for i in 0..4 {
                let a = ((lhs >> (i * 16)) & 0xFFFF) as i16 as i32;
                let b = ((rhs >> (i * 16)) & 0xFFFF) as i16 as i32;
                out[i] = if op == MMX_PACKSSWB { sat_i8(a) as u8 } else { sat_u8(a) };
                out[i + 4] = if op == MMX_PACKSSWB { sat_i8(b) as u8 } else { sat_u8(b) };
            }
            cpu.c_mm[dst] = u64::from_le_bytes(out);
        }
        MMX_PACKSSDW => {
            let mut out = [0u8; 8];
            for i in 0..2 {
                let a = ((lhs >> (i * 32)) & 0xFFFF_FFFF) as i32;
                let b = ((rhs >> (i * 32)) & 0xFFFF_FFFF) as i32;
                out[i * 2..i * 2 + 2].copy_from_slice(&(sat_i16(a) as u16).to_le_bytes());
                out[(i + 2) * 2..(i + 2) * 2 + 2].copy_from_slice(&(sat_i16(b) as u16).to_le_bytes());
            }
            cpu.c_mm[dst] = u64::from_le_bytes(out);
        }
        MMX_PSHUFW => {
            let mut out = 0u64;
            for i in 0..4 {
                let sel = ((imm >> (i * 2)) & 3) as usize;
                let w = (rhs >> (sel * 16)) & 0xFFFF;
                out |= w << (i * 16);
            }
            cpu.c_mm[dst] = out;
        }
        MMX_PMOVMSKB => {
            let b = cpu.c_mm[src].to_le_bytes();
            let mut m = 0u32;
            for i in 0..8 {
                if (b[i] & 0x80) != 0 {
                    m |= 1 << i;
                }
            }
            cpu.set_gpr(dst, m);
        }
        MMX_PINSRW => {
            let w = if src_is_mem { rd16(mem_base, ea) } else { cpu.gpr(src) as u16 } as u64;
            let lane = (imm & 3) as usize;
            let mask = !(0xFFFFu64 << (lane * 16));
            cpu.c_mm[dst] = (lhs & mask) | (w << (lane * 16));
        }
        MMX_PEXTRW => {
            let lane = (imm & 3) as usize;
            let w = ((cpu.c_mm[src] >> (lane * 16)) & 0xFFFF) as u32;
            cpu.set_gpr(dst, w);
        }
        MMX_PSADBW => {
            let a = lhs.to_le_bytes();
            let b = rhs.to_le_bytes();
            let mut sum = 0u64;
            for i in 0..8 {
                sum += a[i].abs_diff(b[i]) as u64;
            }
            cpu.c_mm[dst] = sum;
        }
        MMX_MASKMOVQ => {
            let data = lhs.to_le_bytes();
            let mask = rhs.to_le_bytes();
            for i in 0..8 {
                if (mask[i] & 0x80) != 0 {
                    wr8(mem_base, cpu.c_edi.wrapping_add(i as u32), data[i]);
                }
            }
        }
        MMX_CVTPI2PS => {
            let a = (rhs & 0xFFFF_FFFF) as i32 as f32;
            let b = (rhs >> 32) as i32 as f32;
            cpu.c_xmm[dst][0..4].copy_from_slice(&a.to_le_bytes());
            cpu.c_xmm[dst][4..8].copy_from_slice(&b.to_le_bytes());
        }
        MMX_CVTPS2PI | MMX_CVTTPS2PI => {
            let (f0, f1) = if src_is_mem {
                (f32::from_bits(rd32(mem_base, ea)), f32::from_bits(rd32(mem_base, ea.wrapping_add(4))))
            } else {
                (
                    f32::from_le_bytes(cpu.c_xmm[src][0..4].try_into().unwrap()),
                    f32::from_le_bytes(cpu.c_xmm[src][4..8].try_into().unwrap()),
                )
            };
            let cvt = |x: f32| -> i32 {
                let r = if op == MMX_CVTTPS2PI { x.trunc() } else { x.round_ties_even() };
                if r.is_nan() || r < -2147483648.0 || r >= 2147483648.0 { i32::MIN } else { r as i32 }
            };
            cpu.c_mm[dst] = ((cvt(f0) as u32) as u64) | (((cvt(f1) as u32) as u64) << 32);
        }
        _ => {}
    }
}

// Auxiliary 128-bit SSE/SSE2 ops not lowered inline in `lower_sse.rs`.
pub const SSE_PACKSSWB: u32 = 1;
pub const SSE_PACKSSDW: u32 = 2;
pub const SSE_PACKUSWB: u32 = 3;
pub const SSE_PMADDWD: u32 = 4;
pub const SSE_PMULLW: u32 = 5;
pub const SSE_PMULHW: u32 = 6;
pub const SSE_PMULHUW: u32 = 7;
pub const SSE_PMULUDQ: u32 = 8;
pub const SSE_PSADBW: u32 = 9;
pub const SSE_PAVGB: u32 = 10;
pub const SSE_PAVGW: u32 = 11;
pub const SSE_PMINSW: u32 = 12;
pub const SSE_PMAXSW: u32 = 13;
pub const SSE_PMINUB: u32 = 14;
pub const SSE_PMAXUB: u32 = 15;
pub const SSE_PADDSB: u32 = 16;
pub const SSE_PADDSW: u32 = 17;
pub const SSE_PADDUSB: u32 = 18;
pub const SSE_PADDUSW: u32 = 19;
pub const SSE_PSUBSB: u32 = 20;
pub const SSE_PSUBSW: u32 = 21;
pub const SSE_PSUBUSB: u32 = 22;
pub const SSE_PSUBUSW: u32 = 23;
pub const SSE_PSLLW: u32 = 24;
pub const SSE_PSLLD: u32 = 25;
pub const SSE_PSLLQ: u32 = 26;
pub const SSE_PSLLDQ: u32 = 27;
pub const SSE_PSRLW: u32 = 28;
pub const SSE_PSRLD: u32 = 29;
pub const SSE_PSRLQ: u32 = 30;
pub const SSE_PSRLDQ: u32 = 31;
pub const SSE_PSRAW: u32 = 32;
pub const SSE_PSRAD: u32 = 33;
pub const SSE_PSHUFD: u32 = 34;
pub const SSE_PSHUFLW: u32 = 35;
pub const SSE_PSHUFHW: u32 = 36;
pub const SSE_PUNPCKLBW: u32 = 37;
pub const SSE_PUNPCKHBW: u32 = 38;
pub const SSE_PUNPCKLWD: u32 = 39;
pub const SSE_PUNPCKHWD: u32 = 40;
pub const SSE_PUNPCKLDQ: u32 = 41;
pub const SSE_PUNPCKHDQ: u32 = 42;
pub const SSE_PUNPCKLQDQ: u32 = 43;
pub const SSE_PUNPCKHQDQ: u32 = 44;
pub const SSE_PMOVMSKB: u32 = 45;
pub const SSE_MOVMSKPS: u32 = 46;
pub const SSE_MOVMSKPD: u32 = 47;
pub const SSE_PINSRW: u32 = 48;
pub const SSE_PEXTRW: u32 = 49;
pub const SSE_CMPPS: u32 = 50;
pub const SSE_CMPPD: u32 = 51;
pub const SSE_CMPSS: u32 = 52;
pub const SSE_CMPSD: u32 = 53;
pub const SSE_SHUFPS: u32 = 54;
pub const SSE_SHUFPD: u32 = 55;
pub const SSE_CVTDQ2PS: u32 = 56;
pub const SSE_CVTPS2DQ: u32 = 57;
pub const SSE_CVTTPS2DQ: u32 = 58;
pub const SSE_CVTPS2PD: u32 = 59;
pub const SSE_CVTPD2PS: u32 = 60;
pub const SSE_CVTDQ2PD: u32 = 61;
pub const SSE_CVTPD2DQ: u32 = 62;
pub const SSE_CVTTPD2DQ: u32 = 63;
pub const SSE_MASKMOVDQU: u32 = 64;
pub const SSE_RCPPS: u32 = 65;
pub const SSE_RSQRTPS: u32 = 66;
pub const SSE_MINPS: u32 = 67;
pub const SSE_MAXPS: u32 = 68;
pub const SSE_MINPD: u32 = 69;
pub const SSE_MAXPD: u32 = 70;
pub const SSE_FXSAVE: u32 = 71;
pub const SSE_FXRSTOR: u32 = 72;
pub const SSE_HADDPS: u32 = 73;
pub const SSE_HADDPD: u32 = 74;
pub const SSE_HSUBPS: u32 = 75;
pub const SSE_HSUBPD: u32 = 76;

#[inline]
unsafe fn read_m128(mem_base: usize, ea: u32) -> [u8; 16] {
    let mut b = [0u8; 16];
    core::ptr::copy_nonoverlapping(crate::helpers::g2h(mem_base, ea), b.as_mut_ptr(), 16);
    b
}

#[inline]
fn fcmp_pred(a: f64, b: f64, imm: u8) -> bool {
    match imm & 7 {
        0 => a == b,
        1 => a < b,
        2 => a <= b,
        3 => a.is_nan() || b.is_nan(),
        4 => !(a == b),
        5 => !(a < b),
        6 => !(a <= b),
        _ => !a.is_nan() && !b.is_nan(),
    }
}

#[inline]
fn cvt_f32_i32(x: f32, trunc: bool, mxcsr: u32) -> i32 {
    let r = if trunc {
        x.trunc()
    } else {
        match (mxcsr >> 13) & 3 {
            0 => x.round_ties_even(),
            1 => x.floor(),
            2 => x.ceil(),
            _ => x.trunc(),
        }
    };
    if r.is_nan() || r < -2147483648.0 || r >= 2147483648.0 {
        i32::MIN
    } else {
        r as i32
    }
}

#[inline]
fn cvt_f64_i32(x: f64, trunc: bool, mxcsr: u32) -> i32 {
    let r = if trunc {
        x.trunc()
    } else {
        match (mxcsr >> 13) & 3 {
            0 => x.round_ties_even(),
            1 => x.floor(),
            2 => x.ceil(),
            _ => x.trunc(),
        }
    };
    if r.is_nan() || r < -2147483648.0 || r >= 2147483648.0 {
        i32::MIN
    } else {
        r as i32
    }
}

#[no_mangle]
pub unsafe extern "C" fn ac_jit_sse_op(c: *mut RecompCpu, mem_base: usize, tag: u32, ea: u32) {
    let cpu = &mut *c;
    let op = tag & 0xFF;
    let dst = ((tag >> 8) & 0x7) as usize;
    let src = ((tag >> 12) & 0x7) as usize;
    let src_is_mem = ((tag >> 16) & 1) != 0;
    let src_is_imm = ((tag >> 17) & 1) != 0;
    let imm = ((tag >> 24) & 0xFF) as u8;

    let a = cpu.c_xmm[dst];
    let b: [u8; 16] = if src_is_mem && !matches!(op, SSE_PINSRW | SSE_CMPSS | SSE_CMPSD | SSE_CVTPS2PD | SSE_CVTDQ2PD | SSE_FXSAVE | SSE_FXRSTOR) {
        read_m128(mem_base, ea)
    } else if src_is_imm {
        let mut t = [0u8; 16];
        t[0] = imm;
        t
    } else {
        cpu.c_xmm[src]
    };

    let mut out = [0u8; 16];
    match op {
        SSE_PADDSB | SSE_PSUBSB | SSE_PADDUSB | SSE_PSUBUSB | SSE_PAVGB | SSE_PMINUB | SSE_PMAXUB => {
            for i in 0..16 {
                out[i] = match op {
                    SSE_PADDSB => sat_i8((a[i] as i8 as i32) + (b[i] as i8 as i32)) as u8,
                    SSE_PSUBSB => sat_i8((a[i] as i8 as i32) - (b[i] as i8 as i32)) as u8,
                    SSE_PADDUSB => a[i].saturating_add(b[i]),
                    SSE_PSUBUSB => a[i].saturating_sub(b[i]),
                    SSE_PAVGB => (((a[i] as u16) + (b[i] as u16) + 1) >> 1) as u8,
                    SSE_PMINUB => a[i].min(b[i]),
                    _ => a[i].max(b[i]),
                };
            }
            cpu.c_xmm[dst] = out;
        }
        SSE_PADDSW | SSE_PSUBSW | SSE_PADDUSW | SSE_PSUBUSW | SSE_PMULLW | SSE_PMULHW
        | SSE_PMULHUW | SSE_PAVGW | SSE_PMINSW | SSE_PMAXSW => {
            for i in 0..8 {
                let x = u16::from_le_bytes([a[i * 2], a[i * 2 + 1]]);
                let y = u16::from_le_bytes([b[i * 2], b[i * 2 + 1]]);
                let r: u16 = match op {
                    SSE_PADDSW => sat_i16((x as i16 as i32) + (y as i16 as i32)) as u16,
                    SSE_PSUBSW => sat_i16((x as i16 as i32) - (y as i16 as i32)) as u16,
                    SSE_PADDUSW => x.saturating_add(y),
                    SSE_PSUBUSW => x.saturating_sub(y),
                    SSE_PMULLW => x.wrapping_mul(y),
                    SSE_PMULHW => (((x as i16 as i32) * (y as i16 as i32)) >> 16) as u16,
                    SSE_PMULHUW => (((x as u32) * (y as u32)) >> 16) as u16,
                    SSE_PAVGW => (((x as u32) + (y as u32) + 1) >> 1) as u16,
                    SSE_PMINSW => (x as i16).min(y as i16) as u16,
                    _ => (x as i16).max(y as i16) as u16,
                };
                out[i * 2..i * 2 + 2].copy_from_slice(&r.to_le_bytes());
            }
            cpu.c_xmm[dst] = out;
        }
        SSE_PMULUDQ => {
            for i in 0..2 {
                let x = u32::from_le_bytes(a[i * 8..i * 8 + 4].try_into().unwrap()) as u64;
                let y = u32::from_le_bytes(b[i * 8..i * 8 + 4].try_into().unwrap()) as u64;
                out[i * 8..i * 8 + 8].copy_from_slice(&(x * y).to_le_bytes());
            }
            cpu.c_xmm[dst] = out;
        }
        SSE_PMADDWD => {
            for i in 0..4 {
                let a0 = i16::from_le_bytes([a[i * 4], a[i * 4 + 1]]) as i32;
                let a1 = i16::from_le_bytes([a[i * 4 + 2], a[i * 4 + 3]]) as i32;
                let b0 = i16::from_le_bytes([b[i * 4], b[i * 4 + 1]]) as i32;
                let b1 = i16::from_le_bytes([b[i * 4 + 2], b[i * 4 + 3]]) as i32;
                let r = a0.wrapping_mul(b0).wrapping_add(a1.wrapping_mul(b1));
                out[i * 4..i * 4 + 4].copy_from_slice(&r.to_le_bytes());
            }
            cpu.c_xmm[dst] = out;
        }
        SSE_PACKSSWB | SSE_PACKUSWB => {
            for i in 0..8 {
                let x = i16::from_le_bytes([a[i * 2], a[i * 2 + 1]]) as i32;
                let y = i16::from_le_bytes([b[i * 2], b[i * 2 + 1]]) as i32;
                out[i] = if op == SSE_PACKSSWB { sat_i8(x) as u8 } else { sat_u8(x) };
                out[i + 8] = if op == SSE_PACKSSWB { sat_i8(y) as u8 } else { sat_u8(y) };
            }
            cpu.c_xmm[dst] = out;
        }
        SSE_PACKSSDW => {
            for i in 0..4 {
                let x = i32::from_le_bytes(a[i * 4..i * 4 + 4].try_into().unwrap());
                let y = i32::from_le_bytes(b[i * 4..i * 4 + 4].try_into().unwrap());
                out[i * 2..i * 2 + 2].copy_from_slice(&(sat_i16(x) as u16).to_le_bytes());
                out[(i + 4) * 2..(i + 4) * 2 + 2].copy_from_slice(&(sat_i16(y) as u16).to_le_bytes());
            }
            cpu.c_xmm[dst] = out;
        }
        SSE_PSADBW => {
            let mut s0 = 0u64;
            let mut s1 = 0u64;
            for i in 0..8 {
                s0 += a[i].abs_diff(b[i]) as u64;
                s1 += a[i + 8].abs_diff(b[i + 8]) as u64;
            }
            out[0..8].copy_from_slice(&s0.to_le_bytes());
            out[8..16].copy_from_slice(&s1.to_le_bytes());
            cpu.c_xmm[dst] = out;
        }
        SSE_PSLLW | SSE_PSRLW | SSE_PSRAW => {
            let cnt = u64::from_le_bytes(b[0..8].try_into().unwrap());
            for i in 0..8 {
                let x = u16::from_le_bytes([a[i * 2], a[i * 2 + 1]]);
                let r: u16 = match op {
                    SSE_PSLLW => if cnt >= 16 { 0 } else { x << cnt },
                    SSE_PSRLW => if cnt >= 16 { 0 } else { x >> cnt },
                    _ => ((x as i16) >> cnt.min(15)) as u16,
                };
                out[i * 2..i * 2 + 2].copy_from_slice(&r.to_le_bytes());
            }
            cpu.c_xmm[dst] = out;
        }
        SSE_PSLLD | SSE_PSRLD | SSE_PSRAD => {
            let cnt = u64::from_le_bytes(b[0..8].try_into().unwrap());
            for i in 0..4 {
                let x = u32::from_le_bytes(a[i * 4..i * 4 + 4].try_into().unwrap());
                let r: u32 = match op {
                    SSE_PSLLD => if cnt >= 32 { 0 } else { x << cnt },
                    SSE_PSRLD => if cnt >= 32 { 0 } else { x >> cnt },
                    _ => ((x as i32) >> cnt.min(31)) as u32,
                };
                out[i * 4..i * 4 + 4].copy_from_slice(&r.to_le_bytes());
            }
            cpu.c_xmm[dst] = out;
        }
        SSE_PSLLQ | SSE_PSRLQ => {
            let cnt = u64::from_le_bytes(b[0..8].try_into().unwrap());
            for i in 0..2 {
                let x = u64::from_le_bytes(a[i * 8..i * 8 + 8].try_into().unwrap());
                let r = if cnt >= 64 {
                    0
                } else if op == SSE_PSLLQ {
                    x << cnt
                } else {
                    x >> cnt
                };
                out[i * 8..i * 8 + 8].copy_from_slice(&r.to_le_bytes());
            }
            cpu.c_xmm[dst] = out;
        }
        SSE_PSLLDQ => {
            let s = (imm as usize).min(16);
            if s < 16 {
                out[s..16].copy_from_slice(&a[0..16 - s]);
            }
            cpu.c_xmm[dst] = out;
        }
        SSE_PSRLDQ => {
            let s = (imm as usize).min(16);
            if s < 16 {
                out[0..16 - s].copy_from_slice(&a[s..16]);
            }
            cpu.c_xmm[dst] = out;
        }
        SSE_PSHUFD => {
            for i in 0..4 {
                let sel = ((imm >> (i * 2)) & 3) as usize;
                out[i * 4..i * 4 + 4].copy_from_slice(&b[sel * 4..sel * 4 + 4]);
            }
            cpu.c_xmm[dst] = out;
        }
        SSE_PSHUFLW => {
            for i in 0..4 {
                let sel = ((imm >> (i * 2)) & 3) as usize;
                out[i * 2..i * 2 + 2].copy_from_slice(&b[sel * 2..sel * 2 + 2]);
            }
            out[8..16].copy_from_slice(&b[8..16]);
            cpu.c_xmm[dst] = out;
        }
        SSE_PSHUFHW => {
            out[0..8].copy_from_slice(&b[0..8]);
            for i in 0..4 {
                let sel = ((imm >> (i * 2)) & 3) as usize;
                out[8 + i * 2..8 + i * 2 + 2].copy_from_slice(&b[8 + sel * 2..8 + sel * 2 + 2]);
            }
            cpu.c_xmm[dst] = out;
        }
        SSE_PUNPCKLBW | SSE_PUNPCKHBW => {
            let off = if op == SSE_PUNPCKHBW { 8 } else { 0 };
            for i in 0..8 {
                out[i * 2] = a[off + i];
                out[i * 2 + 1] = b[off + i];
            }
            cpu.c_xmm[dst] = out;
        }
        SSE_PUNPCKLWD | SSE_PUNPCKHWD => {
            let off = if op == SSE_PUNPCKHWD { 8 } else { 0 };
            for i in 0..4 {
                out[i * 4..i * 4 + 2].copy_from_slice(&a[off + i * 2..off + i * 2 + 2]);
                out[i * 4 + 2..i * 4 + 4].copy_from_slice(&b[off + i * 2..off + i * 2 + 2]);
            }
            cpu.c_xmm[dst] = out;
        }
        SSE_PUNPCKLDQ | SSE_PUNPCKHDQ => {
            let off = if op == SSE_PUNPCKHDQ { 8 } else { 0 };
            for i in 0..2 {
                out[i * 8..i * 8 + 4].copy_from_slice(&a[off + i * 4..off + i * 4 + 4]);
                out[i * 8 + 4..i * 8 + 8].copy_from_slice(&b[off + i * 4..off + i * 4 + 4]);
            }
            cpu.c_xmm[dst] = out;
        }
        SSE_PUNPCKLQDQ => {
            out[0..8].copy_from_slice(&a[0..8]);
            out[8..16].copy_from_slice(&b[0..8]);
            cpu.c_xmm[dst] = out;
        }
        SSE_PUNPCKHQDQ => {
            out[0..8].copy_from_slice(&a[8..16]);
            out[8..16].copy_from_slice(&b[8..16]);
            cpu.c_xmm[dst] = out;
        }
        SSE_PMOVMSKB => {
            let mut m = 0u32;
            for i in 0..16 {
                if (cpu.c_xmm[src][i] & 0x80) != 0 {
                    m |= 1 << i;
                }
            }
            cpu.set_gpr(dst, m);
        }
        SSE_MOVMSKPS => {
            let mut m = 0u32;
            for i in 0..4 {
                if (cpu.c_xmm[src][i * 4 + 3] & 0x80) != 0 {
                    m |= 1 << i;
                }
            }
            cpu.set_gpr(dst, m);
        }
        SSE_MOVMSKPD => {
            let mut m = 0u32;
            for i in 0..2 {
                if (cpu.c_xmm[src][i * 8 + 7] & 0x80) != 0 {
                    m |= 1 << i;
                }
            }
            cpu.set_gpr(dst, m);
        }
        SSE_PINSRW => {
            let w = if src_is_mem { rd16(mem_base, ea) } else { cpu.gpr(src) as u16 };
            let lane = (imm & 7) as usize;
            cpu.c_xmm[dst][lane * 2..lane * 2 + 2].copy_from_slice(&w.to_le_bytes());
        }
        SSE_PEXTRW => {
            let lane = (imm & 7) as usize;
            let w = u16::from_le_bytes([cpu.c_xmm[src][lane * 2], cpu.c_xmm[src][lane * 2 + 1]]);
            cpu.set_gpr(dst, w as u32);
        }
        SSE_CMPPS => {
            for i in 0..4 {
                let x = f32::from_le_bytes(a[i * 4..i * 4 + 4].try_into().unwrap()) as f64;
                let y = f32::from_le_bytes(b[i * 4..i * 4 + 4].try_into().unwrap()) as f64;
                let r: u32 = if fcmp_pred(x, y, imm) { u32::MAX } else { 0 };
                out[i * 4..i * 4 + 4].copy_from_slice(&r.to_le_bytes());
            }
            cpu.c_xmm[dst] = out;
        }
        SSE_CMPPD => {
            for i in 0..2 {
                let x = f64::from_le_bytes(a[i * 8..i * 8 + 8].try_into().unwrap());
                let y = f64::from_le_bytes(b[i * 8..i * 8 + 8].try_into().unwrap());
                let r: u64 = if fcmp_pred(x, y, imm) { u64::MAX } else { 0 };
                out[i * 8..i * 8 + 8].copy_from_slice(&r.to_le_bytes());
            }
            cpu.c_xmm[dst] = out;
        }
        SSE_CMPSS => {
            let x = f32::from_le_bytes(a[0..4].try_into().unwrap()) as f64;
            let y = if src_is_mem {
                f32::from_bits(rd32(mem_base, ea)) as f64
            } else {
                f32::from_le_bytes(cpu.c_xmm[src][0..4].try_into().unwrap()) as f64
            };
            let r: u32 = if fcmp_pred(x, y, imm) { u32::MAX } else { 0 };
            cpu.c_xmm[dst][0..4].copy_from_slice(&r.to_le_bytes());
        }
        SSE_CMPSD => {
            let x = f64::from_le_bytes(a[0..8].try_into().unwrap());
            let y = if src_is_mem {
                f64::from_bits(rd64(mem_base, ea))
            } else {
                f64::from_le_bytes(cpu.c_xmm[src][0..8].try_into().unwrap())
            };
            let r: u64 = if fcmp_pred(x, y, imm) { u64::MAX } else { 0 };
            cpu.c_xmm[dst][0..8].copy_from_slice(&r.to_le_bytes());
        }
        SSE_SHUFPS => {
            let s0 = (imm & 3) as usize;
            let s1 = ((imm >> 2) & 3) as usize;
            let s2 = ((imm >> 4) & 3) as usize;
            let s3 = ((imm >> 6) & 3) as usize;
            out[0..4].copy_from_slice(&a[s0 * 4..s0 * 4 + 4]);
            out[4..8].copy_from_slice(&a[s1 * 4..s1 * 4 + 4]);
            out[8..12].copy_from_slice(&b[s2 * 4..s2 * 4 + 4]);
            out[12..16].copy_from_slice(&b[s3 * 4..s3 * 4 + 4]);
            cpu.c_xmm[dst] = out;
        }
        SSE_SHUFPD => {
            let s0 = (imm & 1) as usize;
            let s1 = ((imm >> 1) & 1) as usize;
            out[0..8].copy_from_slice(&a[s0 * 8..s0 * 8 + 8]);
            out[8..16].copy_from_slice(&b[s1 * 8..s1 * 8 + 8]);
            cpu.c_xmm[dst] = out;
        }
        SSE_CVTDQ2PS => {
            for i in 0..4 {
                let x = i32::from_le_bytes(b[i * 4..i * 4 + 4].try_into().unwrap()) as f32;
                out[i * 4..i * 4 + 4].copy_from_slice(&x.to_le_bytes());
            }
            cpu.c_xmm[dst] = out;
        }
        SSE_CVTPS2DQ | SSE_CVTTPS2DQ => {
            let trunc = op == SSE_CVTTPS2DQ;
            let mxcsr = cpu.c_mxcsr;
            for i in 0..4 {
                let x = f32::from_le_bytes(b[i * 4..i * 4 + 4].try_into().unwrap());
                out[i * 4..i * 4 + 4].copy_from_slice(&cvt_f32_i32(x, trunc, mxcsr).to_le_bytes());
            }
            cpu.c_xmm[dst] = out;
        }
        SSE_CVTPS2PD => {
            let (f0, f1) = if src_is_mem {
                (f32::from_bits(rd32(mem_base, ea)), f32::from_bits(rd32(mem_base, ea.wrapping_add(4))))
            } else {
                (
                    f32::from_le_bytes(cpu.c_xmm[src][0..4].try_into().unwrap()),
                    f32::from_le_bytes(cpu.c_xmm[src][4..8].try_into().unwrap()),
                )
            };
            out[0..8].copy_from_slice(&(f0 as f64).to_le_bytes());
            out[8..16].copy_from_slice(&(f1 as f64).to_le_bytes());
            cpu.c_xmm[dst] = out;
        }
        SSE_CVTPD2PS => {
            let d0 = f64::from_le_bytes(b[0..8].try_into().unwrap()) as f32;
            let d1 = f64::from_le_bytes(b[8..16].try_into().unwrap()) as f32;
            out[0..4].copy_from_slice(&d0.to_le_bytes());
            out[4..8].copy_from_slice(&d1.to_le_bytes());
            cpu.c_xmm[dst] = out;
        }
        SSE_CVTDQ2PD => {
            let (i0, i1) = if src_is_mem {
                (rd32(mem_base, ea) as i32, rd32(mem_base, ea.wrapping_add(4)) as i32)
            } else {
                (
                    i32::from_le_bytes(cpu.c_xmm[src][0..4].try_into().unwrap()),
                    i32::from_le_bytes(cpu.c_xmm[src][4..8].try_into().unwrap()),
                )
            };
            out[0..8].copy_from_slice(&(i0 as f64).to_le_bytes());
            out[8..16].copy_from_slice(&(i1 as f64).to_le_bytes());
            cpu.c_xmm[dst] = out;
        }
        SSE_CVTPD2DQ | SSE_CVTTPD2DQ => {
            let trunc = op == SSE_CVTTPD2DQ;
            let mxcsr = cpu.c_mxcsr;
            let d0 = f64::from_le_bytes(b[0..8].try_into().unwrap());
            let d1 = f64::from_le_bytes(b[8..16].try_into().unwrap());
            out[0..4].copy_from_slice(&cvt_f64_i32(d0, trunc, mxcsr).to_le_bytes());
            out[4..8].copy_from_slice(&cvt_f64_i32(d1, trunc, mxcsr).to_le_bytes());
            cpu.c_xmm[dst] = out;
        }
        SSE_MASKMOVDQU => {
            for i in 0..16 {
                if (b[i] & 0x80) != 0 {
                    wr8(mem_base, cpu.c_edi.wrapping_add(i as u32), a[i]);
                }
            }
        }
        SSE_RCPPS => {
            for i in 0..4 {
                let x = f32::from_le_bytes(b[i * 4..i * 4 + 4].try_into().unwrap());
                out[i * 4..i * 4 + 4].copy_from_slice(&(1.0f32 / x).to_le_bytes());
            }
            cpu.c_xmm[dst] = out;
        }
        SSE_RSQRTPS => {
            for i in 0..4 {
                let x = f32::from_le_bytes(b[i * 4..i * 4 + 4].try_into().unwrap());
                out[i * 4..i * 4 + 4].copy_from_slice(&(1.0f32 / x.sqrt()).to_le_bytes());
            }
            cpu.c_xmm[dst] = out;
        }
        SSE_MINPS | SSE_MAXPS => {
            for i in 0..4 {
                let x = f32::from_le_bytes(a[i * 4..i * 4 + 4].try_into().unwrap());
                let y = f32::from_le_bytes(b[i * 4..i * 4 + 4].try_into().unwrap());
                let r = if op == SSE_MINPS {
                    if x < y { x } else { y }
                } else if x > y {
                    x
                } else {
                    y
                };
                out[i * 4..i * 4 + 4].copy_from_slice(&r.to_le_bytes());
            }
            cpu.c_xmm[dst] = out;
        }
        SSE_MINPD | SSE_MAXPD => {
            for i in 0..2 {
                let x = f64::from_le_bytes(a[i * 8..i * 8 + 8].try_into().unwrap());
                let y = f64::from_le_bytes(b[i * 8..i * 8 + 8].try_into().unwrap());
                let r = if op == SSE_MINPD {
                    if x < y { x } else { y }
                } else if x > y {
                    x
                } else {
                    y
                };
                out[i * 8..i * 8 + 8].copy_from_slice(&r.to_le_bytes());
            }
            cpu.c_xmm[dst] = out;
        }
        SSE_FXSAVE => {
            core::ptr::write_bytes(crate::helpers::g2h(mem_base, ea), 0, 512);
            wr16(mem_base, ea, cpu.c_fpu_cw);
            wr16(mem_base, ea.wrapping_add(2), cpu.c_flag_a as u16);
            wr32(mem_base, ea.wrapping_add(24), cpu.c_mxcsr);
            for i in 0..8 {
                core::ptr::copy_nonoverlapping(
                    cpu.c_xmm[i].as_ptr(),
                    crate::helpers::g2h(mem_base, ea.wrapping_add(160 + (i as u32) * 16)),
                    16,
                );
            }
        }
        SSE_FXRSTOR => {
            cpu.c_fpu_cw = rd16(mem_base, ea);
            cpu.c_flag_a = rd16(mem_base, ea.wrapping_add(2)) as u32;
            cpu.c_mxcsr = rd32(mem_base, ea.wrapping_add(24));
            for i in 0..8 {
                core::ptr::copy_nonoverlapping(
                    crate::helpers::g2h(mem_base, ea.wrapping_add(160 + (i as u32) * 16)),
                    cpu.c_xmm[i].as_mut_ptr(),
                    16,
                );
            }
        }
        SSE_HADDPS | SSE_HSUBPS => {
            let a0 = f32::from_le_bytes(a[0..4].try_into().unwrap());
            let a1 = f32::from_le_bytes(a[4..8].try_into().unwrap());
            let a2 = f32::from_le_bytes(a[8..12].try_into().unwrap());
            let a3 = f32::from_le_bytes(a[12..16].try_into().unwrap());
            let b0 = f32::from_le_bytes(b[0..4].try_into().unwrap());
            let b1 = f32::from_le_bytes(b[4..8].try_into().unwrap());
            let b2 = f32::from_le_bytes(b[8..12].try_into().unwrap());
            let b3 = f32::from_le_bytes(b[12..16].try_into().unwrap());
            let r = if op == SSE_HADDPS {
                [a0 + a1, a2 + a3, b0 + b1, b2 + b3]
            } else {
                [a0 - a1, a2 - a3, b0 - b1, b2 - b3]
            };
            for i in 0..4 {
                out[i * 4..i * 4 + 4].copy_from_slice(&r[i].to_le_bytes());
            }
            cpu.c_xmm[dst] = out;
        }
        SSE_HADDPD | SSE_HSUBPD => {
            let a0 = f64::from_le_bytes(a[0..8].try_into().unwrap());
            let a1 = f64::from_le_bytes(a[8..16].try_into().unwrap());
            let b0 = f64::from_le_bytes(b[0..8].try_into().unwrap());
            let b1 = f64::from_le_bytes(b[8..16].try_into().unwrap());
            let (r0, r1) = if op == SSE_HADDPD {
                (a0 + a1, b0 + b1)
            } else {
                (a0 - a1, b0 - b1)
            };
            out[0..8].copy_from_slice(&r0.to_le_bytes());
            out[8..16].copy_from_slice(&r1.to_le_bytes());
            cpu.c_xmm[dst] = out;
        }
        _ => {}
    }
}
