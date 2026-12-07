//! x87, MMX, and SSE/SSE2 lowering for the x86-32 Cranelift JIT.
//! Hot scalar & 128-bit packed SSE/SSE2 ops lower directly to Cranelift IR / ARM64 NEON;
//! x87, MMX, and rare SSE2 ops dispatch to compact Rust helpers.

use crate::cpu::*;
use crate::helpers::HelperId;
use crate::lower::{gpr_info, mf_trusted, mf_xmm, LastCmp, Lowerer};
use iced_x86::RflagsBits;
use crate::mmx::*;
use crate::x87::*;
use cranelift_codegen::ir::condcodes::{FloatCC, IntCC};
use cranelift_codegen::ir::types;
use cranelift_codegen::ir::{ConstantData, Endianness, InstBuilder, MachMemFlags, Value};

#[inline]
fn mf_bitcast() -> MachMemFlags {
    MachMemFlags::new().with_endianness(Endianness::Little)
}
use iced_x86::{Instruction, Mnemonic, OpKind, Register};

#[inline]
pub(crate) fn xmm_index(reg: Register) -> Option<usize> {
    use Register::*;
    Some(match reg {
        XMM0 => 0,
        XMM1 => 1,
        XMM2 => 2,
        XMM3 => 3,
        XMM4 => 4,
        XMM5 => 5,
        XMM6 => 6,
        XMM7 => 7,
        _ => return Option::None,
    })
}

#[inline]
pub(crate) fn mm_index(reg: Register) -> Option<usize> {
    use Register::*;
    Some(match reg {
        MM0 => 0,
        MM1 => 1,
        MM2 => 2,
        MM3 => 3,
        MM4 => 4,
        MM5 => 5,
        MM6 => 6,
        MM7 => 7,
        _ => return Option::None,
    })
}

#[inline]
pub(crate) fn st_index(reg: Register) -> Option<u32> {
    use Register::*;
    Some(match reg {
        ST0 => 0,
        ST1 => 1,
        ST2 => 2,
        ST3 => 3,
        ST4 => 4,
        ST5 => 5,
        ST6 => 6,
        ST7 => 7,
        _ => return Option::None,
    })
}

impl<'a, 'b> Lowerer<'a, 'b> {
    #[inline]
    fn read_xmm_vec(&mut self, idx: usize, ty: types::Type) -> Value {
        let v = self.b.use_var(self.xmms[idx]);
        if ty == types::I8X16 {
            v
        } else {
            self.b.ins().bitcast(ty, mf_bitcast(), v)
        }
    }
    #[inline]
    fn write_xmm_vec(&mut self, idx: usize, v: Value) {
        let ty = self.b.func.dfg.value_type(v);
        let raw = if ty == types::I8X16 {
            v
        } else {
            self.b.ins().bitcast(types::I8X16, mf_bitcast(), v)
        };
        self.b.def_var(self.xmms[idx], raw);
    }
    #[inline]
    fn read_xmm_f32(&mut self, idx: usize) -> Value {
        let v = self.read_xmm_vec(idx, types::F32X4);
        self.b.ins().extractlane(v, 0)
    }
    #[inline]
    fn write_xmm_f32(&mut self, idx: usize, f: Value) {
        let v = self.read_xmm_vec(idx, types::F32X4);
        let nv = self.b.ins().insertlane(v, f, 0);
        self.write_xmm_vec(idx, nv);
    }
    #[inline]
    fn write_xmm_f32_zero(&mut self, idx: usize, f: Value) {
        let z = self.b.ins().f32const(0.0);
        let zv = self.b.ins().splat(types::F32X4, z);
        let nv = self.b.ins().insertlane(zv, f, 0);
        self.write_xmm_vec(idx, nv);
    }
    #[inline]
    fn read_xmm_f64(&mut self, idx: usize) -> Value {
        let v = self.read_xmm_vec(idx, types::F64X2);
        self.b.ins().extractlane(v, 0)
    }
    #[inline]
    fn write_xmm_f64(&mut self, idx: usize, f: Value) {
        let v = self.read_xmm_vec(idx, types::F64X2);
        let nv = self.b.ins().insertlane(v, f, 0);
        self.write_xmm_vec(idx, nv);
    }
    #[inline]
    fn write_xmm_f64_zero(&mut self, idx: usize, f: Value) {
        let z = self.b.ins().f64const(0.0);
        let zv = self.b.ins().splat(types::F64X2, z);
        let nv = self.b.ins().insertlane(zv, f, 0);
        self.write_xmm_vec(idx, nv);
    }

    fn read_op_f32(&mut self, ins: &Instruction, op: u32) -> Value {
        match ins.op_kind(op) {
            OpKind::Register => self.read_xmm_f32(xmm_index(ins.op_register(op)).unwrap()),
            OpKind::Memory => {
                let ptr = self.mem_host_ptr(ins);
                self.b.ins().load(types::F32, mf_xmm(), ptr, 0)
            }
            _ => self.b.ins().f32const(0.0),
        }
    }

    fn read_op_f64(&mut self, ins: &Instruction, op: u32) -> Value {
        match ins.op_kind(op) {
            OpKind::Register => self.read_xmm_f64(xmm_index(ins.op_register(op)).unwrap()),
            OpKind::Memory => {
                let ptr = self.mem_host_ptr(ins);
                self.b.ins().load(types::F64, mf_xmm(), ptr, 0)
            }
            _ => self.b.ins().f64const(0.0),
        }
    }

    fn read_op_vec(&mut self, ins: &Instruction, op: u32, ty: types::Type) -> Value {
        match ins.op_kind(op) {
            OpKind::Register => self.read_xmm_vec(xmm_index(ins.op_register(op)).unwrap(), ty),
            OpKind::Memory => {
                let ptr = self.mem_host_ptr(ins);
                self.b.ins().load(ty, mf_xmm(), ptr, 0)
            }
            _ => {
                let z = self.b.ins().iconst(types::I64, 0);
                let v = self.b.ins().splat(types::I64X2, z);
                if ty == types::I64X2 {
                    v
                } else {
                    self.b.ins().bitcast(ty, mf_bitcast(), v)
                }
            }
        }
    }

    fn has_mm_operand(ins: &Instruction) -> bool {
        for i in 0..ins.op_count() {
            if ins.op_kind(i) == OpKind::Register && mm_index(ins.op_register(i)).is_some() {
                return true;
            }
        }
        false
    }

    /// Try to lower an x87, MMX, or SSE/SSE2 instruction.
    /// Returns `Ok(true)` if handled, `Ok(false)` if not an FP/SIMD instruction.
    pub(crate) fn try_lower_fp_simd(&mut self, ins: &Instruction) -> Result<bool, String> {
        let m = ins.mnemonic();
        if self.try_lower_x87(ins, m)? {
            return Ok(true);
        }
        if m == Mnemonic::Emms || m == Mnemonic::Femms || Self::has_mm_operand(ins) {
            if self.try_lower_mmx(ins, m)? {
                return Ok(true);
            }
        }
        self.try_lower_sse(ins, m)
    }

    fn call_x87(&mut self, tag: u32, ea: Value, sync_eflags: bool, sync_eax: bool) {
        if sync_eflags {
            self.flush_eflags_to_cpu();
        }
        if sync_eax {
            let eax = self.read_gpr32(0);
            self.b.ins().store(mf_trusted(), eax, self.cpu, GPR_OFFSETS[0]);
        }
        let t = self.b.ins().iconst(types::I32, tag as i64);
        let gv = self.helper_gv(HelperId::X87Op);
        let fptr = self.b.ins().symbol_value(types::I64, gv);
        self.b
            .ins()
            .call_indirect(self.sig_u32_u32, fptr, &[self.cpu, self.mem_base, t, ea]);
        if sync_eflags {
            self.reload_eflags_from_cpu();
        }
        if sync_eax {
            let eax = self.b.ins().load(types::I32, mf_trusted(), self.cpu, GPR_OFFSETS[0]);
            self.write_gpr32(0, eax);
        }
    }

    // ---- Inline x87 sliding-window helpers (zero C/Rust helper call on hot path) ----
    #[inline]
    fn x87_slot_addr(&mut self, sp: Value, off: i32) -> (Value, Value) {
        let idx = if off == 0 {
            self.b.ins().band_imm_s(sp, (RECOMP_X87_SLOTS as i64) - 1)
        } else {
            let s = self.b.ins().iadd_imm_s(sp, off as i64);
            self.b.ins().band_imm_s(s, (RECOMP_X87_SLOTS as i64) - 1)
        };
        let idx64 = self.b.ins().uextend(types::I64, idx);
        let boff = self.b.ins().ishl_imm_s(idx64, 3);
        let base = self.b.ins().iadd(self.cpu, boff);
        (base, base)
    }

    #[inline]
    fn x87_load_st(&mut self, sp: Value, off: i32) -> Value {
        let (base, _) = self.x87_slot_addr(sp, off);
        self.b.ins().load(types::F64, mf_trusted(), base, OFF_ST_WIN)
    }

    #[inline]
    fn x87_store_st(&mut self, sp: Value, off: i32, val: Value) {
        let (base, _) = self.x87_slot_addr(sp, off);
        self.b.ins().store(mf_trusted(), val, base, OFF_ST_WIN);
        let z64 = self.b.ins().iconst(types::I64, 0);
        self.b.ins().store(mf_trusted(), z64, base, OFF_ST_I64_WIN);
    }

    fn x87_ensure_window(&mut self, sp: Value) -> Value {
        // Fast check: 9 <= sp <= 247  <=>  (sp - 9) as u32 <= 238
        let shifted = self.b.ins().iadd_imm_s(sp, -9);
        let oob = self.b.ins().icmp_imm_s(IntCC::UnsignedGreaterThan, shifted, 238);
        let cold_blk = self.b.create_block();
        let cont_blk = self.b.create_block();
        let sp_out = self.b.append_block_param(cont_blk, types::I32);
        let ba_sp = [cranelift_codegen::ir::BlockArg::Value(sp)];
        self.b.ins().brif(oob, cold_blk, &[], cont_blk, &ba_sp);

        self.b.switch_to_block(cold_blk);
        self.b.seal_block(cold_blk);
        let gv = self.helper_gv(HelperId::FpRecenter);
        let fptr = self.b.ins().symbol_value(types::I64, gv);
        self.b.ins().call_indirect(self.sig_cpu_only, fptr, &[self.cpu]);
        let new_sp = self.b.ins().load(types::I32, mf_trusted(), self.cpu, OFF_FP_SP);
        let ba_new = [cranelift_codegen::ir::BlockArg::Value(new_sp)];
        self.b.ins().jump(cont_blk, &ba_new);

        self.b.switch_to_block(cont_blk);
        self.b.seal_block(cont_blk);
        sp_out
    }

    fn x87_push(&mut self, val: Value) {
        let sp0 = self.b.ins().load(types::I32, mf_trusted(), self.cpu, OFF_FP_SP);
        let sp = self.x87_ensure_window(sp0);
        let nsp = self.b.ins().iadd_imm_s(sp, -1);
        self.b.ins().store(mf_trusted(), nsp, self.cpu, OFF_FP_SP);
        self.x87_store_st(nsp, 0, val);
    }

    fn x87_pop_n(&mut self, sp: Value, n: i64) {
        let nsp = self.b.ins().iadd_imm_s(sp, n);
        self.b.ins().store(mf_trusted(), nsp, self.cpu, OFF_FP_SP);
        let _ = self.x87_ensure_window(nsp);
    }

    fn x87_read_mem_fp(&mut self, ins: &Instruction, mem_w: u32) -> Value {
        let ptr = self.mem_host_ptr(ins);
        if mem_w == 4 {
            let f = self.b.ins().load(types::F32, mf_xmm(), ptr, 0);
            self.b.ins().fpromote(types::F64, f)
        } else {
            self.b.ins().load(types::F64, mf_xmm(), ptr, 0)
        }
    }

    fn x87_read_mem_int(&mut self, ins: &Instruction, mem_w: u32) -> Value {
        let ptr = self.mem_host_ptr(ins);
        let iv = if mem_w == 2 {
            let v16 = self.b.ins().load(types::I16, mf_xmm(), ptr, 0);
            self.b.ins().sextend(types::I32, v16)
        } else {
            self.b.ins().load(types::I32, mf_xmm(), ptr, 0)
        };
        self.b.ins().fcvt_from_sint(types::F64, iv)
    }

    fn x87_set_sw_cmp(&mut self, a: Value, b: Value) {
        let unord = self.b.ins().fcmp(FloatCC::Unordered, a, b);
        let lt = self.b.ins().fcmp(FloatCC::LessThan, a, b);
        let eq = self.b.ins().fcmp(FloatCC::Equal, a, b);
        let c0_b = self.b.ins().bor(unord, lt);
        let c3_b = self.b.ins().bor(unord, eq);
        let c0 = self.b.ins().uextend(types::I32, c0_b);
        let c2 = self.b.ins().uextend(types::I32, unord);
        let c3 = self.b.ins().uextend(types::I32, c3_b);
        let b0 = self.b.ins().ishl_imm_s(c0, 8);
        let b2 = self.b.ins().ishl_imm_s(c2, 10);
        let b3 = self.b.ins().ishl_imm_s(c3, 14);
        let bits = self.b.ins().bor(b0, b2);
        let bits = self.b.ins().bor(bits, b3);
        let old = self.b.ins().load(types::I32, mf_trusted(), self.cpu, OFF_FPU_SW);
        let cleared = self.b.ins().band_imm_s(old, !((1i64 << 14) | (1i64 << 10) | (1i64 << 8)));
        let nsw = self.b.ins().bor(cleared, bits);
        self.b.ins().store(mf_trusted(), nsw, self.cpu, OFF_FPU_SW);
    }

    fn x87_set_eflags_cmp(&mut self, a: Value, b: Value) {
        let live = self.cur_live_flags;
        if (live & (RflagsBits::CF | RflagsBits::ZF | RflagsBits::PF)) != 0 {
            let unord = self.b.ins().fcmp(FloatCC::Unordered, a, b);
            if (live & RflagsBits::CF) != 0 {
                let lt = self.b.ins().fcmp(FloatCC::LessThan, a, b);
                let cf_b = self.b.ins().bor(unord, lt);
                let cf = self.b.ins().uextend(types::I32, cf_b);
                self.b.def_var(self.cf, cf);
            }
            if (live & RflagsBits::ZF) != 0 {
                let eq = self.b.ins().fcmp(FloatCC::Equal, a, b);
                let zf_b = self.b.ins().bor(unord, eq);
                let zf = self.b.ins().uextend(types::I32, zf_b);
                self.b.def_var(self.zf, zf);
            }
            if (live & RflagsBits::PF) != 0 {
                let pf = self.b.ins().uextend(types::I32, unord);
                self.b.def_var(self.pf, pf);
            }
        }
        if (live & (RflagsBits::SF | RflagsBits::OF | RflagsBits::AF)) != 0 {
            let zero = self.b.ins().iconst(types::I32, 0);
            if (live & RflagsBits::SF) != 0 { self.b.def_var(self.sf, zero); }
            if (live & RflagsBits::OF) != 0 { self.b.def_var(self.of, zero); }
            if (live & RflagsBits::AF) != 0 { self.b.def_var(self.af, zero); }
        }
        self.last_cmp = Some(LastCmp::Fcmp { a, b });
    }

    fn try_lower_x87(&mut self, ins: &Instruction, m: Mnemonic) -> Result<bool, String> {
        let op_cnt = ins.op_count();
        let is_mem = (op_cnt >= 1 && ins.op0_kind() == OpKind::Memory)
            || (op_cnt >= 2 && ins.op1_kind() == OpKind::Memory);
        let mem_w = if is_mem { ins.memory_size().size() as u32 } else { 0 };

        let mut sti = 1u32;
        let mut dst_is_sti = false;
        if !is_mem {
            if op_cnt == 1 && ins.op0_kind() == OpKind::Register {
                if let Some(i) = st_index(ins.op0_register()) {
                    sti = i;
                }
            } else if op_cnt == 2 {
                let s0 = st_index(ins.op0_register());
                let s1 = st_index(ins.op1_register());
                match (s0, s1) {
                    (Some(0), Some(i)) => {
                        sti = i;
                        dst_is_sti = false;
                    }
                    (Some(i), Some(0)) => {
                        sti = i;
                        dst_is_sti = true;
                    }
                    (Some(i), _) => {
                        sti = i;
                        dst_is_sti = true;
                    }
                    _ => {}
                }
            }
        }

        // Fast inline lowering for hot x87 ops (no C/Rust helper call, no register spill).
        match m {
            Mnemonic::Wait | Mnemonic::Fnop => return Ok(true),
            Mnemonic::Fld if !is_mem || mem_w == 4 || mem_w == 8 => {
                let v = if is_mem {
                    self.x87_read_mem_fp(ins, mem_w)
                } else {
                    let sp = self.b.ins().load(types::I32, mf_trusted(), self.cpu, OFF_FP_SP);
                    self.x87_load_st(sp, sti as i32)
                };
                self.x87_push(v);
                return Ok(true);
            }
            Mnemonic::Fldz | Mnemonic::Fld1 | Mnemonic::Fldpi | Mnemonic::Fldl2t | Mnemonic::Fldl2e
            | Mnemonic::Fldlg2 | Mnemonic::Fldln2 => {
                let c = match m {
                    Mnemonic::Fldz => 0.0f64,
                    Mnemonic::Fld1 => 1.0f64,
                    Mnemonic::Fldpi => core::f64::consts::PI,
                    Mnemonic::Fldl2t => core::f64::consts::LOG2_10,
                    Mnemonic::Fldl2e => core::f64::consts::LOG2_E,
                    Mnemonic::Fldlg2 => core::f64::consts::LOG10_2,
                    _ => core::f64::consts::LN_2,
                };
                let v = self.b.ins().f64const(c);
                self.x87_push(v);
                return Ok(true);
            }
            Mnemonic::Fild if is_mem && (mem_w == 2 || mem_w == 4) => {
                let v = self.x87_read_mem_int(ins, mem_w);
                self.x87_push(v);
                return Ok(true);
            }
            Mnemonic::Fst | Mnemonic::Fstp if !is_mem || mem_w == 4 || mem_w == 8 => {
                let sp = self.b.ins().load(types::I32, mf_trusted(), self.cpu, OFF_FP_SP);
                let v = self.x87_load_st(sp, 0);
                if is_mem {
                    let ptr = self.mem_host_ptr(ins);
                    if mem_w == 4 {
                        let f = self.b.ins().fdemote(types::F32, v);
                        self.b.ins().store(mf_xmm(), f, ptr, 0);
                    } else {
                        self.b.ins().store(mf_xmm(), v, ptr, 0);
                    }
                } else {
                    self.x87_store_st(sp, sti as i32, v);
                }
                if m == Mnemonic::Fstp {
                    self.x87_pop_n(sp, 1);
                }
                return Ok(true);
            }
            Mnemonic::Fadd | Mnemonic::Faddp | Mnemonic::Fiadd
            | Mnemonic::Fsub | Mnemonic::Fsubp | Mnemonic::Fisub
            | Mnemonic::Fsubr | Mnemonic::Fsubrp | Mnemonic::Fisubr
            | Mnemonic::Fmul | Mnemonic::Fmulp | Mnemonic::Fimul
            | Mnemonic::Fdiv | Mnemonic::Fdivp | Mnemonic::Fidiv
            | Mnemonic::Fdivr | Mnemonic::Fdivrp | Mnemonic::Fidivr
                if !is_mem || mem_w == 2 || mem_w == 4 || mem_w == 8 =>
            {
                let sp = self.b.ins().load(types::I32, mf_trusted(), self.cpu, OFF_FP_SP);
                let st0 = self.x87_load_st(sp, 0);
                let pop = matches!(
                    m,
                    Mnemonic::Faddp | Mnemonic::Fsubp | Mnemonic::Fsubrp | Mnemonic::Fmulp | Mnemonic::Fdivp | Mnemonic::Fdivrp
                );
                let is_int = matches!(
                    m,
                    Mnemonic::Fiadd | Mnemonic::Fisub | Mnemonic::Fisubr | Mnemonic::Fimul | Mnemonic::Fidiv | Mnemonic::Fidivr
                );
                let (lhs, rhs, dst_off) = if is_mem {
                    let mem_v = if is_int {
                        self.x87_read_mem_int(ins, mem_w)
                    } else {
                        self.x87_read_mem_fp(ins, mem_w)
                    };
                    (st0, mem_v, 0)
                } else if dst_is_sti || pop {
                    let sti_v = self.x87_load_st(sp, sti as i32);
                    (sti_v, st0, sti as i32)
                } else {
                    let sti_v = self.x87_load_st(sp, sti as i32);
                    (st0, sti_v, 0)
                };
                let res = match m {
                    Mnemonic::Fadd | Mnemonic::Faddp | Mnemonic::Fiadd => self.b.ins().fadd(lhs, rhs),
                    Mnemonic::Fsub | Mnemonic::Fsubp | Mnemonic::Fisub => self.b.ins().fsub(lhs, rhs),
                    Mnemonic::Fsubr | Mnemonic::Fsubrp | Mnemonic::Fisubr => self.b.ins().fsub(rhs, lhs),
                    Mnemonic::Fmul | Mnemonic::Fmulp | Mnemonic::Fimul => self.b.ins().fmul(lhs, rhs),
                    Mnemonic::Fdiv | Mnemonic::Fdivp | Mnemonic::Fidiv => self.b.ins().fdiv(lhs, rhs),
                    _ => self.b.ins().fdiv(rhs, lhs),
                };
                self.x87_store_st(sp, dst_off, res);
                if pop {
                    self.x87_pop_n(sp, 1);
                }
                return Ok(true);
            }
            Mnemonic::Fchs | Mnemonic::Fabs | Mnemonic::Fsqrt => {
                let sp = self.b.ins().load(types::I32, mf_trusted(), self.cpu, OFF_FP_SP);
                let v = self.x87_load_st(sp, 0);
                let r = match m {
                    Mnemonic::Fchs => self.b.ins().fneg(v),
                    Mnemonic::Fabs => self.b.ins().fabs(v),
                    _ => self.b.ins().sqrt(v),
                };
                self.x87_store_st(sp, 0, r);
                return Ok(true);
            }
            Mnemonic::Fxch => {
                let sp = self.b.ins().load(types::I32, mf_trusted(), self.cpu, OFF_FP_SP);
                let a = self.x87_load_st(sp, 0);
                let b = self.x87_load_st(sp, sti as i32);
                self.x87_store_st(sp, 0, b);
                self.x87_store_st(sp, sti as i32, a);
                return Ok(true);
            }
            Mnemonic::Fcom | Mnemonic::Fucom | Mnemonic::Fcomp | Mnemonic::Fucomp
            | Mnemonic::Fcompp | Mnemonic::Fucompp | Mnemonic::Ftst
                if !is_mem || mem_w == 4 || mem_w == 8 =>
            {
                let sp = self.b.ins().load(types::I32, mf_trusted(), self.cpu, OFF_FP_SP);
                let a = self.x87_load_st(sp, 0);
                let b = if m == Mnemonic::Ftst {
                    self.b.ins().f64const(0.0)
                } else if is_mem {
                    self.x87_read_mem_fp(ins, mem_w)
                } else {
                    self.x87_load_st(sp, sti as i32)
                };
                self.x87_set_sw_cmp(a, b);
                if matches!(m, Mnemonic::Fcomp | Mnemonic::Fucomp) {
                    self.x87_pop_n(sp, 1);
                } else if matches!(m, Mnemonic::Fcompp | Mnemonic::Fucompp) {
                    self.x87_pop_n(sp, 2);
                }
                return Ok(true);
            }
            Mnemonic::Fcomi | Mnemonic::Fucomi | Mnemonic::Fcomip | Mnemonic::Fucomip => {
                let sp = self.b.ins().load(types::I32, mf_trusted(), self.cpu, OFF_FP_SP);
                let a = self.x87_load_st(sp, 0);
                let b = self.x87_load_st(sp, sti as i32);
                self.x87_set_eflags_cmp(a, b);
                if matches!(m, Mnemonic::Fcomip | Mnemonic::Fucomip) {
                    self.x87_pop_n(sp, 1);
                }
                return Ok(true);
            }
            Mnemonic::Fnstsw | Mnemonic::Fstsw => {
                let sp = self.b.ins().load(types::I32, mf_trusted(), self.cpu, OFF_FP_SP);
                let top = self.b.ins().band_imm_s(sp, 7);
                let top = self.b.ins().ishl_imm_s(top, 11);
                let sw = self.b.ins().load(types::I32, mf_trusted(), self.cpu, OFF_FPU_SW);
                let sw = self.b.ins().band_imm_s(sw, !(7i64 << 11));
                let sw = self.b.ins().bor(sw, top);
                let sw16 = self.b.ins().band_imm_s(sw, 0xFFFF);
                if is_mem {
                    let ptr = self.mem_host_ptr(ins);
                    let w16 = self.b.ins().ireduce(types::I16, sw16);
                    self.b.ins().store(mf_xmm(), w16, ptr, 0);
                } else {
                    let eax = self.read_gpr32(0);
                    let hi = self.b.ins().band_imm_s(eax, 0xFFFF_0000u32 as i64);
                    let neax = self.b.ins().bor(hi, sw16);
                    self.write_gpr32(0, neax);
                }
                return Ok(true);
            }
            Mnemonic::Fcmovb | Mnemonic::Fcmove | Mnemonic::Fcmovbe | Mnemonic::Fcmovu
            | Mnemonic::Fcmovnb | Mnemonic::Fcmovne | Mnemonic::Fcmovnbe | Mnemonic::Fcmovnu => {
                let cc = match m {
                    Mnemonic::Fcmovb => 2,
                    Mnemonic::Fcmove => 4,
                    Mnemonic::Fcmovbe => 6,
                    Mnemonic::Fcmovu => 10,
                    Mnemonic::Fcmovnb => 3,
                    Mnemonic::Fcmovne => 5,
                    Mnemonic::Fcmovnbe => 7,
                    _ => 11,
                };
                let cond = self.eval_cc_bool(cc);
                let sp = self.b.ins().load(types::I32, mf_trusted(), self.cpu, OFF_FP_SP);
                let cur = self.x87_load_st(sp, 0);
                let src = self.x87_load_st(sp, sti as i32);
                let res = self.b.ins().select(cond, src, cur);
                self.x87_store_st(sp, 0, res);
                return Ok(true);
            }
            _ => {}
        }

        let ea = if is_mem {
            self.compute_ea32(ins)
        } else {
            self.b.ins().iconst(types::I32, 0)
        };

        let (xop, w, st_override, sync_eflags, sync_eax) = match m {
            Mnemonic::Fld => (X87_FLD, mem_w, None, false, false),
            Mnemonic::Fst => (X87_FST, mem_w, None, false, false),
            Mnemonic::Fstp => (X87_FSTP, mem_w, None, false, false),
            Mnemonic::Fild => (X87_FILD, mem_w, None, false, false),
            Mnemonic::Fist => (X87_FIST, mem_w, None, false, false),
            Mnemonic::Fistp => (X87_FISTP, mem_w, None, false, false),
            Mnemonic::Fisttp => (X87_FISTTP, mem_w, None, false, false),
            Mnemonic::Fsin => (X87_FSIN, 0, Some(0), false, false),
            Mnemonic::Fcos => (X87_FCOS, 0, Some(0), false, false),
            Mnemonic::Fsincos => (X87_FSINCOS, 0, Some(0), false, false),
            Mnemonic::Fptan => (X87_FPTAN, 0, Some(0), false, false),
            Mnemonic::Fpatan => (X87_FPATAN, 0, Some(0), false, false),
            Mnemonic::F2xm1 => (X87_F2XM1, 0, Some(0), false, false),
            Mnemonic::Fyl2x => (X87_FYL2X, 0, Some(0), false, false),
            Mnemonic::Fyl2xp1 => (X87_FYL2XP1, 0, Some(0), false, false),
            Mnemonic::Fscale => (X87_FSCALE, 0, Some(0), false, false),
            Mnemonic::Fprem => (X87_FPREM, 0, Some(0), false, false),
            Mnemonic::Fprem1 => (X87_FPREM1, 0, Some(0), false, false),
            Mnemonic::Frndint => (X87_FRNDINT, 0, Some(0), false, false),
            Mnemonic::Fxtract => (X87_FXTRACT, 0, Some(0), false, false),
            Mnemonic::Ficom => (X87_FICOM, mem_w, None, false, false),
            Mnemonic::Ficomp => (X87_FICOMP, mem_w, None, false, false),
            Mnemonic::Fxam => (X87_FXAM, 0, Some(0), false, false),
            Mnemonic::Fnstcw | Mnemonic::Fstcw => (X87_FNSTCW, 2, Some(0), false, false),
            Mnemonic::Fldcw => (X87_FLDCW, 2, Some(0), false, false),
            Mnemonic::Fninit | Mnemonic::Finit => (X87_FNINIT, 0, Some(0), false, false),
            Mnemonic::Fnclex | Mnemonic::Fclex => (X87_FNCLEX, 0, Some(0), false, false),
            Mnemonic::Ffree | Mnemonic::Ffreep => (X87_FFREE, 0, None, false, false),
            Mnemonic::Fdecstp => (X87_FDECSTP, 0, Some(0), false, false),
            Mnemonic::Fincstp => (X87_FINCSTP, 0, Some(0), false, false),
            Mnemonic::Fnstenv | Mnemonic::Fstenv => (X87_FNSTENV, 0, Some(0), false, false),
            Mnemonic::Fldenv => (X87_FLDENV, 0, Some(0), false, false),
            Mnemonic::Fnsave | Mnemonic::Fsave => (X87_FNSAVE, 0, Some(0), false, false),
            Mnemonic::Frstor => (X87_FRSTOR, 0, Some(0), false, false),
            _ => return Ok(false),
        };

        let tag = pack_x87(xop, w, st_override.unwrap_or(sti), is_mem, dst_is_sti);
        self.call_x87(tag, ea, sync_eflags, sync_eax);
        Ok(true)
    }

    fn call_mmx_or_sse(&mut self, helper: HelperId, tag: u32, ea: Value, sync_gpr: Option<usize>, read_gpr: Option<usize>) {
        let touch_xmm = helper == HelperId::SseOp
            || matches!(
                tag & 0xFF,
                MMX_MOVDQ2Q | MMX_MOVQ2DQ | MMX_CVTPI2PS | MMX_CVTPS2PI | MMX_CVTTPS2PI
            );
        if touch_xmm {
            self.flush_xmms_to_cpu();
        }
        if let Some(r) = read_gpr {
            let v = self.read_gpr32(r);
            self.b.ins().store(mf_trusted(), v, self.cpu, GPR_OFFSETS[r]);
        }
        let t = self.b.ins().iconst(types::I32, tag as i64);
        let gv = self.helper_gv(helper);
        let fptr = self.b.ins().symbol_value(types::I64, gv);
        self.b
            .ins()
            .call_indirect(self.sig_u32_u32, fptr, &[self.cpu, self.mem_base, t, ea]);
        if let Some(r) = sync_gpr {
            let v = self.b.ins().load(types::I32, mf_trusted(), self.cpu, GPR_OFFSETS[r]);
            self.write_gpr32(r, v);
        }
        if touch_xmm {
            self.reload_xmms_from_cpu();
        }
    }

    fn try_lower_mmx(&mut self, ins: &Instruction, m: Mnemonic) -> Result<bool, String> {
        if m == Mnemonic::Emms || m == Mnemonic::Femms {
            return Ok(true);
        }
        let mut dst = 0u32;
        let mut src = 0u32;
        let mut src_is_mem = false;
        let mut src_is_imm = false;
        let mut imm = 0u8;
        let mut ea = self.b.ins().iconst(types::I32, 0);
        let mut sync_gpr = None;
        let mut read_gpr = None;

        if m == Mnemonic::Movd {
            if ins.op0_kind() == OpKind::Register && mm_index(ins.op0_register()).is_some() {
                dst = mm_index(ins.op0_register()).unwrap() as u32;
                if ins.op1_kind() == OpKind::Memory {
                    src_is_mem = true;
                    ea = self.compute_ea32(ins);
                } else {
                    let g = gpr_info(ins.op1_register()).unwrap().0;
                    src = g as u32;
                    read_gpr = Some(g);
                }
                let tag = pack_mmx(MMX_MOVD_TO_MM, dst, src, src_is_mem, false, 0);
                self.call_mmx_or_sse(HelperId::MmxOp, tag, ea, None, read_gpr);
                return Ok(true);
            } else {
                src = mm_index(ins.op1_register()).unwrap() as u32;
                if ins.op0_kind() == OpKind::Memory {
                    src_is_mem = true;
                    ea = self.compute_ea32(ins);
                } else {
                    let g = gpr_info(ins.op0_register()).unwrap().0;
                    dst = g as u32;
                    sync_gpr = Some(g);
                }
                let tag = pack_mmx(MMX_MOVD_FROM_MM, dst, src, src_is_mem, false, 0);
                self.call_mmx_or_sse(HelperId::MmxOp, tag, ea, sync_gpr, None);
                return Ok(true);
            }
        }
        if matches!(m, Mnemonic::Movq | Mnemonic::Movntq) {
            if ins.op0_kind() == OpKind::Memory {
                ea = self.compute_ea32(ins);
                src = mm_index(ins.op1_register()).unwrap() as u32;
                let tag = pack_mmx(MMX_MOVQ_STORE, 0, src, false, false, 0);
                self.call_mmx_or_sse(HelperId::MmxOp, tag, ea, None, None);
                return Ok(true);
            } else {
                dst = mm_index(ins.op0_register()).unwrap() as u32;
                if ins.op1_kind() == OpKind::Memory {
                    src_is_mem = true;
                    ea = self.compute_ea32(ins);
                } else {
                    src = mm_index(ins.op1_register()).unwrap() as u32;
                }
                let tag = pack_mmx(MMX_MOVQ_LOAD, dst, src, src_is_mem, false, 0);
                self.call_mmx_or_sse(HelperId::MmxOp, tag, ea, None, None);
                return Ok(true);
            }
        }
        if m == Mnemonic::Movdq2q {
            dst = mm_index(ins.op0_register()).unwrap() as u32;
            src = xmm_index(ins.op1_register()).unwrap() as u32;
            let tag = pack_mmx(MMX_MOVDQ2Q, dst, src, false, false, 0);
            self.call_mmx_or_sse(HelperId::MmxOp, tag, ea, None, None);
            return Ok(true);
        }
        if m == Mnemonic::Movq2dq {
            dst = xmm_index(ins.op0_register()).unwrap() as u32;
            src = mm_index(ins.op1_register()).unwrap() as u32;
            let tag = pack_mmx(MMX_MOVQ2DQ, dst, src, false, false, 0);
            self.call_mmx_or_sse(HelperId::MmxOp, tag, ea, None, None);
            return Ok(true);
        }
        if m == Mnemonic::Pmovmskb {
            let g = gpr_info(ins.op0_register()).unwrap().0;
            dst = g as u32;
            src = mm_index(ins.op1_register()).unwrap() as u32;
            let tag = pack_mmx(MMX_PMOVMSKB, dst, src, false, false, 0);
            self.call_mmx_or_sse(HelperId::MmxOp, tag, ea, Some(g), None);
            return Ok(true);
        }
        if m == Mnemonic::Pextrw {
            let g = gpr_info(ins.op0_register()).unwrap().0;
            dst = g as u32;
            src = mm_index(ins.op1_register()).unwrap() as u32;
            imm = ins.immediate8();
            let tag = pack_mmx(MMX_PEXTRW, dst, src, false, false, imm);
            self.call_mmx_or_sse(HelperId::MmxOp, tag, ea, Some(g), None);
            return Ok(true);
        }
        if m == Mnemonic::Pinsrw {
            dst = mm_index(ins.op0_register()).unwrap() as u32;
            imm = ins.immediate8();
            if ins.op1_kind() == OpKind::Memory {
                src_is_mem = true;
                ea = self.compute_ea32(ins);
            } else {
                let g = gpr_info(ins.op1_register()).unwrap().0;
                src = g as u32;
                read_gpr = Some(g);
            }
            let tag = pack_mmx(MMX_PINSRW, dst, src, src_is_mem, false, imm);
            self.call_mmx_or_sse(HelperId::MmxOp, tag, ea, None, read_gpr);
            return Ok(true);
        }
        if m == Mnemonic::Maskmovq {
            dst = mm_index(ins.op0_register()).unwrap() as u32;
            src = mm_index(ins.op1_register()).unwrap() as u32;
            let tag = pack_mmx(MMX_MASKMOVQ, dst, src, false, false, 0);
            self.call_mmx_or_sse(HelperId::MmxOp, tag, ea, None, Some(7));
            return Ok(true);
        }
        if matches!(m, Mnemonic::Cvtpi2ps | Mnemonic::Cvtps2pi | Mnemonic::Cvttps2pi) {
            let op = match m {
                Mnemonic::Cvtpi2ps => MMX_CVTPI2PS,
                Mnemonic::Cvtps2pi => MMX_CVTPS2PI,
                _ => MMX_CVTTPS2PI,
            };
            dst = xmm_index(ins.op0_register())
                .or_else(|| mm_index(ins.op0_register()))
                .unwrap() as u32;
            if ins.op1_kind() == OpKind::Memory {
                src_is_mem = true;
                ea = self.compute_ea32(ins);
            } else {
                src = xmm_index(ins.op1_register())
                    .or_else(|| mm_index(ins.op1_register()))
                    .unwrap() as u32;
            }
            let tag = pack_mmx(op, dst, src, src_is_mem, false, 0);
            self.call_mmx_or_sse(HelperId::MmxOp, tag, ea, None, None);
            return Ok(true);
        }

        let op = match m {
            Mnemonic::Paddb => MMX_PADDB,
            Mnemonic::Paddw => MMX_PADDW,
            Mnemonic::Paddd => MMX_PADDD,
            Mnemonic::Paddq => MMX_PADDQ,
            Mnemonic::Paddsb => MMX_PADDSB,
            Mnemonic::Paddsw => MMX_PADDSW,
            Mnemonic::Paddusb => MMX_PADDUSB,
            Mnemonic::Paddusw => MMX_PADDUSW,
            Mnemonic::Psubb => MMX_PSUBB,
            Mnemonic::Psubw => MMX_PSUBW,
            Mnemonic::Psubd => MMX_PSUBD,
            Mnemonic::Psubq => MMX_PSUBQ,
            Mnemonic::Psubsb => MMX_PSUBSB,
            Mnemonic::Psubsw => MMX_PSUBSW,
            Mnemonic::Psubusb => MMX_PSUBUSB,
            Mnemonic::Psubusw => MMX_PSUBUSW,
            Mnemonic::Pmullw => MMX_PMULLW,
            Mnemonic::Pmulhw => MMX_PMULHW,
            Mnemonic::Pmulhuw => MMX_PMULHUW,
            Mnemonic::Pmuludq => MMX_PMULUDQ,
            Mnemonic::Pmaddwd => MMX_PMADDWD,
            Mnemonic::Pand => MMX_PAND,
            Mnemonic::Pandn => MMX_PANDN,
            Mnemonic::Por => MMX_POR,
            Mnemonic::Pxor => MMX_PXOR,
            Mnemonic::Psllw => MMX_PSLLW,
            Mnemonic::Pslld => MMX_PSLLD,
            Mnemonic::Psllq => MMX_PSLLQ,
            Mnemonic::Psrlw => MMX_PSRLW,
            Mnemonic::Psrld => MMX_PSRLD,
            Mnemonic::Psrlq => MMX_PSRLQ,
            Mnemonic::Psraw => MMX_PSRAW,
            Mnemonic::Psrad => MMX_PSRAD,
            Mnemonic::Pcmpeqb => MMX_PCMPEQB,
            Mnemonic::Pcmpeqw => MMX_PCMPEQW,
            Mnemonic::Pcmpeqd => MMX_PCMPEQD,
            Mnemonic::Pcmpgtb => MMX_PCMPGTB,
            Mnemonic::Pcmpgtw => MMX_PCMPGTW,
            Mnemonic::Pcmpgtd => MMX_PCMPGTD,
            Mnemonic::Punpcklbw => MMX_PUNPCKLBW,
            Mnemonic::Punpckhbw => MMX_PUNPCKHBW,
            Mnemonic::Punpcklwd => MMX_PUNPCKLWD,
            Mnemonic::Punpckhwd => MMX_PUNPCKHWD,
            Mnemonic::Punpckldq => MMX_PUNPCKLDQ,
            Mnemonic::Punpckhdq => MMX_PUNPCKHDQ,
            Mnemonic::Packsswb => MMX_PACKSSWB,
            Mnemonic::Packssdw => MMX_PACKSSDW,
            Mnemonic::Packuswb => MMX_PACKUSWB,
            Mnemonic::Pshufw => MMX_PSHUFW,
            Mnemonic::Pavgb => MMX_PAVGB,
            Mnemonic::Pavgw => MMX_PAVGW,
            Mnemonic::Pminsw => MMX_PMINSW,
            Mnemonic::Pmaxsw => MMX_PMAXSW,
            Mnemonic::Pminub => MMX_PMINUB,
            Mnemonic::Pmaxub => MMX_PMAXUB,
            Mnemonic::Psadbw => MMX_PSADBW,
            _ => return Ok(false),
        };

        dst = mm_index(ins.op0_register()).unwrap() as u32;
        if ins.op_count() >= 2 {
            match ins.op1_kind() {
                OpKind::Memory => {
                    src_is_mem = true;
                    ea = self.compute_ea32(ins);
                }
                OpKind::Register => {
                    src = mm_index(ins.op1_register()).unwrap() as u32;
                }
                OpKind::Immediate8 => {
                    src_is_imm = true;
                    imm = ins.immediate8();
                }
                _ => {}
            }
        }
        if ins.op_count() >= 3 && ins.op2_kind() == OpKind::Immediate8 {
            imm = ins.immediate8();
        }
        let tag = pack_mmx(op, dst, src, src_is_mem, src_is_imm, imm);
        self.call_mmx_or_sse(HelperId::MmxOp, tag, ea, None, None);
        Ok(true)
    }

    fn try_lower_sse(&mut self, ins: &Instruction, m: Mnemonic) -> Result<bool, String> {
        match m {
            // ---------------- Scalar FP Moves ----------------
            Mnemonic::Movss => {
                if ins.op0_kind() == OpKind::Memory {
                    let v = self.read_xmm_f32(xmm_index(ins.op1_register()).unwrap());
                    let ptr = self.mem_host_ptr(ins);
                    self.b.ins().store(mf_xmm(), v, ptr, 0);
                } else {
                    let d = xmm_index(ins.op0_register()).unwrap();
                    let v = self.read_op_f32(ins, 1);
                    if ins.op1_kind() == OpKind::Memory {
                        self.write_xmm_f32_zero(d, v);
                    } else {
                        self.write_xmm_f32(d, v);
                    }
                }
                return Ok(true);
            }
            Mnemonic::Movsd => {
                // String `movsd` has MemoryESEDI/MemorySegESI operands (neither is an XMM register).
                let is_sse = (ins.op_count() >= 1 && ins.op0_kind() == OpKind::Register && xmm_index(ins.op0_register()).is_some())
                    || (ins.op_count() >= 2 && ins.op1_kind() == OpKind::Register && xmm_index(ins.op1_register()).is_some());
                if !is_sse {
                    return Ok(false);
                }
                if ins.op0_kind() == OpKind::Memory {
                    let v = self.read_xmm_f64(xmm_index(ins.op1_register()).unwrap());
                    let ptr = self.mem_host_ptr(ins);
                    self.b.ins().store(mf_xmm(), v, ptr, 0);
                } else {
                    let d = xmm_index(ins.op0_register()).unwrap();
                    let v = self.read_op_f64(ins, 1);
                    if ins.op1_kind() == OpKind::Memory {
                        self.write_xmm_f64_zero(d, v);
                    } else {
                        self.write_xmm_f64(d, v);
                    }
                }
                return Ok(true);
            }

            // ---------------- Packed 128-bit Moves ----------------
            Mnemonic::Movaps
            | Mnemonic::Movups
            | Mnemonic::Movapd
            | Mnemonic::Movupd
            | Mnemonic::Movdqa
            | Mnemonic::Movdqu
            | Mnemonic::Movntps
            | Mnemonic::Movntpd
            | Mnemonic::Movntdq
            | Mnemonic::Lddqu => {
                if ins.op0_kind() == OpKind::Memory {
                    let v = self.read_xmm_vec(xmm_index(ins.op1_register()).unwrap(), types::I64X2);
                    let ptr = self.mem_host_ptr(ins);
                    self.b.ins().store(mf_xmm(), v, ptr, 0);
                } else {
                    let d = xmm_index(ins.op0_register()).unwrap();
                    let v = self.read_op_vec(ins, 1, types::I64X2);
                    self.write_xmm_vec(d, v);
                }
                return Ok(true);
            }
            Mnemonic::Movlps | Mnemonic::Movlpd => {
                if ins.op0_kind() == OpKind::Memory {
                    let s = xmm_index(ins.op1_register()).unwrap();
                    let sv = self.read_xmm_vec(s, types::I64X2);
                    let v = self.b.ins().extractlane(sv, 0);
                    let ptr = self.mem_host_ptr(ins);
                    self.b.ins().store(mf_xmm(), v, ptr, 0);
                } else {
                    let d = xmm_index(ins.op0_register()).unwrap();
                    let ptr = self.mem_host_ptr(ins);
                    let v = self.b.ins().load(types::I64, mf_xmm(), ptr, 0);
                    let dv = self.read_xmm_vec(d, types::I64X2);
                    let nv = self.b.ins().insertlane(dv, v, 0);
                    self.write_xmm_vec(d, nv);
                }
                return Ok(true);
            }
            Mnemonic::Movhps | Mnemonic::Movhpd => {
                if ins.op0_kind() == OpKind::Memory {
                    let s = xmm_index(ins.op1_register()).unwrap();
                    let sv = self.read_xmm_vec(s, types::I64X2);
                    let v = self.b.ins().extractlane(sv, 1);
                    let ptr = self.mem_host_ptr(ins);
                    self.b.ins().store(mf_xmm(), v, ptr, 0);
                } else {
                    let d = xmm_index(ins.op0_register()).unwrap();
                    let ptr = self.mem_host_ptr(ins);
                    let v = self.b.ins().load(types::I64, mf_xmm(), ptr, 0);
                    let dv = self.read_xmm_vec(d, types::I64X2);
                    let nv = self.b.ins().insertlane(dv, v, 1);
                    self.write_xmm_vec(d, nv);
                }
                return Ok(true);
            }
            Mnemonic::Movlhps => {
                let d = xmm_index(ins.op0_register()).unwrap();
                let s = xmm_index(ins.op1_register()).unwrap();
                let sv = self.read_xmm_vec(s, types::I64X2);
                let lo = self.b.ins().extractlane(sv, 0);
                let dv = self.read_xmm_vec(d, types::I64X2);
                let nv = self.b.ins().insertlane(dv, lo, 1);
                self.write_xmm_vec(d, nv);
                return Ok(true);
            }
            Mnemonic::Movhlps => {
                let d = xmm_index(ins.op0_register()).unwrap();
                let s = xmm_index(ins.op1_register()).unwrap();
                let sv = self.read_xmm_vec(s, types::I64X2);
                let hi = self.b.ins().extractlane(sv, 1);
                let dv = self.read_xmm_vec(d, types::I64X2);
                let nv = self.b.ins().insertlane(dv, hi, 0);
                self.write_xmm_vec(d, nv);
                return Ok(true);
            }
            Mnemonic::Movd => {
                if ins.op0_kind() == OpKind::Register && xmm_index(ins.op0_register()).is_some() {
                    let d = xmm_index(ins.op0_register()).unwrap();
                    let v = self.read_op32(ins, 1);
                    let z = self.b.ins().iconst(types::I32, 0);
                    let zv = self.b.ins().splat(types::I32X4, z);
                    let nv = self.b.ins().insertlane(zv, v, 0);
                    self.write_xmm_vec(d, nv);
                } else {
                    let s = xmm_index(ins.op1_register()).unwrap();
                    let sv = self.read_xmm_vec(s, types::I32X4);
                    let v = self.b.ins().extractlane(sv, 0);
                    self.write_op32(ins, 0, v);
                }
                return Ok(true);
            }
            Mnemonic::Movq => {
                if ins.op0_kind() == OpKind::Memory {
                    let s = xmm_index(ins.op1_register()).unwrap();
                    let sv = self.read_xmm_vec(s, types::I64X2);
                    let v = self.b.ins().extractlane(sv, 0);
                    let ptr = self.mem_host_ptr(ins);
                    self.b.ins().store(mf_xmm(), v, ptr, 0);
                } else {
                    let d = xmm_index(ins.op0_register()).unwrap();
                    let v = if ins.op1_kind() == OpKind::Memory {
                        let ptr = self.mem_host_ptr(ins);
                        self.b.ins().load(types::I64, mf_xmm(), ptr, 0)
                    } else {
                        let s = xmm_index(ins.op1_register()).unwrap();
                        let sv = self.read_xmm_vec(s, types::I64X2);
                        self.b.ins().extractlane(sv, 0)
                    };
                    let z = self.b.ins().iconst(types::I64, 0);
                    let zv = self.b.ins().splat(types::I64X2, z);
                    let nv = self.b.ins().insertlane(zv, v, 0);
                    self.write_xmm_vec(d, nv);
                }
                return Ok(true);
            }

            // ---------------- Scalar FP Arithmetic ----------------
            Mnemonic::Addss | Mnemonic::Subss | Mnemonic::Mulss | Mnemonic::Divss
            | Mnemonic::Minss | Mnemonic::Maxss => {
                let d = xmm_index(ins.op0_register()).unwrap();
                let a = self.read_xmm_f32(d);
                let b = self.read_op_f32(ins, 1);
                let r = match m {
                    Mnemonic::Addss => self.b.ins().fadd(a, b),
                    Mnemonic::Subss => self.b.ins().fsub(a, b),
                    Mnemonic::Mulss => self.b.ins().fmul(a, b),
                    Mnemonic::Divss => self.b.ins().fdiv(a, b),
                    Mnemonic::Minss => {
                        let lt = self.b.ins().fcmp(FloatCC::LessThan, a, b);
                        self.b.ins().select(lt, a, b)
                    }
                    _ => {
                        let gt = self.b.ins().fcmp(FloatCC::GreaterThan, a, b);
                        self.b.ins().select(gt, a, b)
                    }
                };
                self.write_xmm_f32(d, r);
                return Ok(true);
            }
            Mnemonic::Sqrtss | Mnemonic::Rcpss | Mnemonic::Rsqrtss => {
                let d = xmm_index(ins.op0_register()).unwrap();
                let b = self.read_op_f32(ins, 1);
                let one = self.b.ins().f32const(1.0);
                let r = match m {
                    Mnemonic::Sqrtss => self.b.ins().sqrt(b),
                    Mnemonic::Rcpss => self.b.ins().fdiv(one, b),
                    _ => {
                        let sq = self.b.ins().sqrt(b);
                        self.b.ins().fdiv(one, sq)
                    }
                };
                self.write_xmm_f32(d, r);
                return Ok(true);
            }
            Mnemonic::Addsd | Mnemonic::Subsd | Mnemonic::Mulsd | Mnemonic::Divsd
            | Mnemonic::Minsd | Mnemonic::Maxsd => {
                let d = xmm_index(ins.op0_register()).unwrap();
                let a = self.read_xmm_f64(d);
                let b = self.read_op_f64(ins, 1);
                let r = match m {
                    Mnemonic::Addsd => self.b.ins().fadd(a, b),
                    Mnemonic::Subsd => self.b.ins().fsub(a, b),
                    Mnemonic::Mulsd => self.b.ins().fmul(a, b),
                    Mnemonic::Divsd => self.b.ins().fdiv(a, b),
                    Mnemonic::Minsd => {
                        let lt = self.b.ins().fcmp(FloatCC::LessThan, a, b);
                        self.b.ins().select(lt, a, b)
                    }
                    _ => {
                        let gt = self.b.ins().fcmp(FloatCC::GreaterThan, a, b);
                        self.b.ins().select(gt, a, b)
                    }
                };
                self.write_xmm_f64(d, r);
                return Ok(true);
            }
            Mnemonic::Sqrtsd => {
                let d = xmm_index(ins.op0_register()).unwrap();
                let b = self.read_op_f64(ins, 1);
                let r = self.b.ins().sqrt(b);
                self.write_xmm_f64(d, r);
                return Ok(true);
            }

            // ---------------- Scalar FP Compare ----------------
            Mnemonic::Comiss | Mnemonic::Ucomiss => {
                let a = self.read_xmm_f32(xmm_index(ins.op0_register()).unwrap());
                let b = self.read_op_f32(ins, 1);
                self.x87_set_eflags_cmp(a, b);
                return Ok(true);
            }
            Mnemonic::Comisd | Mnemonic::Ucomisd => {
                let a = self.read_xmm_f64(xmm_index(ins.op0_register()).unwrap());
                let b = self.read_op_f64(ins, 1);
                self.x87_set_eflags_cmp(a, b);
                return Ok(true);
            }

            // ---------------- Scalar FP Conversions ----------------
            Mnemonic::Cvtsi2ss => {
                let d = xmm_index(ins.op0_register()).unwrap();
                let iv = self.read_op32(ins, 1);
                let fv = self.b.ins().fcvt_from_sint(types::F32, iv);
                self.write_xmm_f32(d, fv);
                return Ok(true);
            }
            Mnemonic::Cvtsi2sd => {
                let d = xmm_index(ins.op0_register()).unwrap();
                let iv = self.read_op32(ins, 1);
                let fv = self.b.ins().fcvt_from_sint(types::F64, iv);
                self.write_xmm_f64(d, fv);
                return Ok(true);
            }
            Mnemonic::Cvtss2sd => {
                let d = xmm_index(ins.op0_register()).unwrap();
                let v = self.read_op_f32(ins, 1);
                let r = self.b.ins().fpromote(types::F64, v);
                self.write_xmm_f64(d, r);
                return Ok(true);
            }
            Mnemonic::Cvtsd2ss => {
                let d = xmm_index(ins.op0_register()).unwrap();
                let v = self.read_op_f64(ins, 1);
                let r = self.b.ins().fdemote(types::F32, v);
                self.write_xmm_f32(d, r);
                return Ok(true);
            }
            Mnemonic::Shufps => {
                let d = xmm_index(ins.op0_register()).unwrap();
                let a = self.read_xmm_vec(d, types::I8X16);
                let b = self.read_op_vec(ins, 1, types::I8X16);
                let imm8 = ins.immediate8();
                let mut mask = [0u8; 16];
                let lanes = [
                    (imm8 & 3) * 4,
                    ((imm8 >> 2) & 3) * 4,
                    16 + ((imm8 >> 4) & 3) * 4,
                    16 + ((imm8 >> 6) & 3) * 4,
                ];
                for (i, &base) in lanes.iter().enumerate() {
                    mask[i * 4] = base;
                    mask[i * 4 + 1] = base + 1;
                    mask[i * 4 + 2] = base + 2;
                    mask[i * 4 + 3] = base + 3;
                }
                let imm = self.b.func.dfg.immediates.push(ConstantData::from(mask.as_slice()));
                let r = self.b.ins().shuffle(a, b, imm);
                self.write_xmm_vec(d, r);
                return Ok(true);
            }
            Mnemonic::Shufpd => {
                let d = xmm_index(ins.op0_register()).unwrap();
                let a = self.read_xmm_vec(d, types::I8X16);
                let b = self.read_op_vec(ins, 1, types::I8X16);
                let imm8 = ins.immediate8();
                let mut mask = [0u8; 16];
                let b0 = (imm8 & 1) * 8;
                let b1 = 16 + ((imm8 >> 1) & 1) * 8;
                for j in 0..8 {
                    mask[j] = b0 + j as u8;
                    mask[8 + j] = b1 + j as u8;
                }
                let imm = self.b.func.dfg.immediates.push(ConstantData::from(mask.as_slice()));
                let r = self.b.ins().shuffle(a, b, imm);
                self.write_xmm_vec(d, r);
                return Ok(true);
            }
            Mnemonic::Pshufd => {
                let d = xmm_index(ins.op0_register()).unwrap();
                let s = self.read_op_vec(ins, 1, types::I8X16);
                let imm8 = ins.immediate8();
                let mut mask = [0u8; 16];
                for i in 0..4 {
                    let base = ((imm8 >> (i * 2)) & 3) * 4;
                    mask[i * 4] = base;
                    mask[i * 4 + 1] = base + 1;
                    mask[i * 4 + 2] = base + 2;
                    mask[i * 4 + 3] = base + 3;
                }
                let imm = self.b.func.dfg.immediates.push(ConstantData::from(mask.as_slice()));
                let r = self.b.ins().shuffle(s, s, imm);
                self.write_xmm_vec(d, r);
                return Ok(true);
            }
            Mnemonic::Punpckldq | Mnemonic::Unpcklps => {
                let d = xmm_index(ins.op0_register()).unwrap();
                let a = self.read_xmm_vec(d, types::I8X16);
                let b = self.read_op_vec(ins, 1, types::I8X16);
                let mask: [u8; 16] = [0, 1, 2, 3, 16, 17, 18, 19, 4, 5, 6, 7, 20, 21, 22, 23];
                let imm = self.b.func.dfg.immediates.push(ConstantData::from(mask.as_slice()));
                let r = self.b.ins().shuffle(a, b, imm);
                self.write_xmm_vec(d, r);
                return Ok(true);
            }
            Mnemonic::Punpckhdq | Mnemonic::Unpckhps => {
                let d = xmm_index(ins.op0_register()).unwrap();
                let a = self.read_xmm_vec(d, types::I8X16);
                let b = self.read_op_vec(ins, 1, types::I8X16);
                let mask: [u8; 16] = [8, 9, 10, 11, 24, 25, 26, 27, 12, 13, 14, 15, 28, 29, 30, 31];
                let imm = self.b.func.dfg.immediates.push(ConstantData::from(mask.as_slice()));
                let r = self.b.ins().shuffle(a, b, imm);
                self.write_xmm_vec(d, r);
                return Ok(true);
            }
            Mnemonic::Cvtps2pd => {
                let d = xmm_index(ins.op0_register()).unwrap();
                // Read only 8 bytes when source is memory (m64) so page-boundary reads never fault.
                let (f0, f1) = if ins.op1_kind() == OpKind::Memory {
                    let ptr = self.mem_host_ptr(ins);
                    (
                        self.b.ins().load(types::F32, mf_xmm(), ptr, 0),
                        self.b.ins().load(types::F32, mf_xmm(), ptr, 4),
                    )
                } else {
                    let s = xmm_index(ins.op1_register()).unwrap();
                    let sv = self.read_xmm_vec(s, types::F32X4);
                    (
                        self.b.ins().extractlane(sv, 0),
                        self.b.ins().extractlane(sv, 1),
                    )
                };
                let d0 = self.b.ins().fpromote(types::F64, f0);
                let d1 = self.b.ins().fpromote(types::F64, f1);
                let dv = self.b.ins().splat(types::F64X2, d0);
                let dv = self.b.ins().insertlane(dv, d1, 1);
                self.write_xmm_vec(d, dv);
                return Ok(true);
            }
            Mnemonic::Cvtpd2ps => {
                let d = xmm_index(ins.op0_register()).unwrap();
                let (d0, d1) = if ins.op1_kind() == OpKind::Memory {
                    let ptr = self.mem_host_ptr(ins);
                    (
                        self.b.ins().load(types::F64, mf_xmm(), ptr, 0),
                        self.b.ins().load(types::F64, mf_xmm(), ptr, 8),
                    )
                } else {
                    let s = xmm_index(ins.op1_register()).unwrap();
                    let sv = self.read_xmm_vec(s, types::F64X2);
                    (
                        self.b.ins().extractlane(sv, 0),
                        self.b.ins().extractlane(sv, 1),
                    )
                };
                let f0 = self.b.ins().fdemote(types::F32, d0);
                let f1 = self.b.ins().fdemote(types::F32, d1);
                let z = self.b.ins().f32const(0.0);
                let fv = self.b.ins().splat(types::F32X4, z);
                let fv = self.b.ins().insertlane(fv, f0, 0);
                let fv = self.b.ins().insertlane(fv, f1, 1);
                self.write_xmm_vec(d, fv);
                return Ok(true);
            }
            Mnemonic::Cvtdq2ps => {
                let d = xmm_index(ins.op0_register()).unwrap();
                let v = self.read_op_vec(ins, 1, types::I32X4);
                let r = self.b.ins().fcvt_from_sint(types::F32X4, v);
                self.write_xmm_vec(d, r);
                return Ok(true);
            }
            Mnemonic::Cvttss2si | Mnemonic::Cvtss2si => {
                let v = self.read_op_f32(ins, 1);
                let rv = if m == Mnemonic::Cvtss2si {
                    let mxcsr = self.b.ins().load(types::I32, mf_trusted(), self.cpu, OFF_MXCSR);
                    let rm = self.b.ins().ushr_imm_s(mxcsr, 13);
                    let rm = self.b.ins().band_imm_s(rm, 3);
                    let r_near = self.b.ins().nearest(v);
                    let r_floor = self.b.ins().floor(v);
                    let r_ceil = self.b.ins().ceil(v);
                    let r_trunc = self.b.ins().trunc(v);
                    let is_1 = self.b.ins().icmp_imm(IntCC::Equal, rm, 1);
                    let is_2 = self.b.ins().icmp_imm(IntCC::Equal, rm, 2);
                    let is_3 = self.b.ins().icmp_imm(IntCC::Equal, rm, 3);
                    let r01 = self.b.ins().select(is_1, r_floor, r_near);
                    let r012 = self.b.ins().select(is_2, r_ceil, r01);
                    self.b.ins().select(is_3, r_trunc, r012)
                } else {
                    v
                };
                // Safe x86 indefinite (0x80000000) on NaN or out-of-range
                let lo = self.b.ins().f32const(-2147483648.0);
                let hi = self.b.ins().f32const(2147483648.0);
                let ok_lo = self.b.ins().fcmp(FloatCC::GreaterThanOrEqual, rv, lo);
                let ok_hi = self.b.ins().fcmp(FloatCC::LessThan, rv, hi);
                let ok = self.b.ins().band(ok_lo, ok_hi);
                let sat = self.b.ins().fcvt_to_sint_sat(types::I32, rv);
                let indef = self.b.ins().iconst(types::I32, i32::MIN as i64);
                let res = self.b.ins().select(ok, sat, indef);
                let g = gpr_info(ins.op0_register()).unwrap().0;
                self.write_gpr32(g, res);
                return Ok(true);
            }
            Mnemonic::Cvttsd2si | Mnemonic::Cvtsd2si => {
                let v = self.read_op_f64(ins, 1);
                let rv = if m == Mnemonic::Cvtsd2si {
                    let mxcsr = self.b.ins().load(types::I32, mf_trusted(), self.cpu, OFF_MXCSR);
                    let rm = self.b.ins().ushr_imm_s(mxcsr, 13);
                    let rm = self.b.ins().band_imm_s(rm, 3);
                    let r_near = self.b.ins().nearest(v);
                    let r_floor = self.b.ins().floor(v);
                    let r_ceil = self.b.ins().ceil(v);
                    let r_trunc = self.b.ins().trunc(v);
                    let is_1 = self.b.ins().icmp_imm(IntCC::Equal, rm, 1);
                    let is_2 = self.b.ins().icmp_imm(IntCC::Equal, rm, 2);
                    let is_3 = self.b.ins().icmp_imm(IntCC::Equal, rm, 3);
                    let r01 = self.b.ins().select(is_1, r_floor, r_near);
                    let r012 = self.b.ins().select(is_2, r_ceil, r01);
                    self.b.ins().select(is_3, r_trunc, r012)
                } else {
                    v
                };
                let lo = self.b.ins().f64const(-2147483648.0);
                let hi = self.b.ins().f64const(2147483648.0);
                let ok_lo = self.b.ins().fcmp(FloatCC::GreaterThanOrEqual, rv, lo);
                let ok_hi = self.b.ins().fcmp(FloatCC::LessThan, rv, hi);
                let ok = self.b.ins().band(ok_lo, ok_hi);
                let sat = self.b.ins().fcvt_to_sint_sat(types::I32, rv);
                let indef = self.b.ins().iconst(types::I32, i32::MIN as i64);
                let res = self.b.ins().select(ok, sat, indef);
                let g = gpr_info(ins.op0_register()).unwrap().0;
                self.write_gpr32(g, res);
                return Ok(true);
            }

            // ---------------- Packed 128-bit NEON FP Arithmetic ----------------
            Mnemonic::Addps | Mnemonic::Subps | Mnemonic::Mulps | Mnemonic::Divps => {
                let d = xmm_index(ins.op0_register()).unwrap();
                let a = self.read_xmm_vec(d, types::F32X4);
                let b = self.read_op_vec(ins, 1, types::F32X4);
                let r = match m {
                    Mnemonic::Addps => self.b.ins().fadd(a, b),
                    Mnemonic::Subps => self.b.ins().fsub(a, b),
                    Mnemonic::Mulps => self.b.ins().fmul(a, b),
                    _ => self.b.ins().fdiv(a, b),
                };
                self.write_xmm_vec(d, r);
                return Ok(true);
            }
            Mnemonic::Sqrtps => {
                let d = xmm_index(ins.op0_register()).unwrap();
                let b = self.read_op_vec(ins, 1, types::F32X4);
                let r = self.b.ins().sqrt(b);
                self.write_xmm_vec(d, r);
                return Ok(true);
            }
            Mnemonic::Rcpps | Mnemonic::Rsqrtps => {
                let d = xmm_index(ins.op0_register()).unwrap();
                let b = self.read_op_vec(ins, 1, types::F32X4);
                let one_s = self.b.ins().f32const(1.0);
                let one = self.b.ins().splat(types::F32X4, one_s);
                let denom = if m == Mnemonic::Rsqrtps { self.b.ins().sqrt(b) } else { b };
                let r = self.b.ins().fdiv(one, denom);
                self.write_xmm_vec(d, r);
                return Ok(true);
            }
            Mnemonic::Minps | Mnemonic::Maxps => {
                // Exact x86 semantics: if a < b (or a > b) choose a, else b (handles NaN & -0.0).
                let d = xmm_index(ins.op0_register()).unwrap();
                let a = self.read_xmm_vec(d, types::F32X4);
                let b = self.read_op_vec(ins, 1, types::F32X4);
                let cc = if m == Mnemonic::Minps { FloatCC::LessThan } else { FloatCC::GreaterThan };
                let mask = self.b.ins().fcmp(cc, a, b);
                let mask_f = self.b.ins().bitcast(types::F32X4, mf_bitcast(), mask);
                let r = self.b.ins().bitselect(mask_f, a, b);
                self.write_xmm_vec(d, r);
                return Ok(true);
            }
            Mnemonic::Minpd | Mnemonic::Maxpd => {
                let d = xmm_index(ins.op0_register()).unwrap();
                let a = self.read_xmm_vec(d, types::F64X2);
                let b = self.read_op_vec(ins, 1, types::F64X2);
                let cc = if m == Mnemonic::Minpd { FloatCC::LessThan } else { FloatCC::GreaterThan };
                let mask = self.b.ins().fcmp(cc, a, b);
                let mask_f = self.b.ins().bitcast(types::F64X2, mf_bitcast(), mask);
                let r = self.b.ins().bitselect(mask_f, a, b);
                self.write_xmm_vec(d, r);
                return Ok(true);
            }
            Mnemonic::Punpcklqdq | Mnemonic::Unpcklpd => {
                let d = xmm_index(ins.op0_register()).unwrap();
                let a = self.read_xmm_vec(d, types::I8X16);
                let b = self.read_op_vec(ins, 1, types::I8X16);
                let mask = [0, 1, 2, 3, 4, 5, 6, 7, 16, 17, 18, 19, 20, 21, 22, 23];
                let imm = self.b.func.dfg.immediates.push(mask.as_slice().into());
                let r = self.b.ins().shuffle(a, b, imm);
                self.write_xmm_vec(d, r);
                return Ok(true);
            }
            Mnemonic::Punpckhqdq | Mnemonic::Unpckhpd => {
                let d = xmm_index(ins.op0_register()).unwrap();
                let a = self.read_xmm_vec(d, types::I8X16);
                let b = self.read_op_vec(ins, 1, types::I8X16);
                let mask = [8, 9, 10, 11, 12, 13, 14, 15, 24, 25, 26, 27, 28, 29, 30, 31];
                let imm = self.b.func.dfg.immediates.push(mask.as_slice().into());
                let r = self.b.ins().shuffle(a, b, imm);
                self.write_xmm_vec(d, r);
                return Ok(true);
            }
            Mnemonic::Cmpps => {
                let d = xmm_index(ins.op0_register()).unwrap();
                let a = self.read_xmm_vec(d, types::F32X4);
                let b = self.read_op_vec(ins, 1, types::F32X4);
                let pred = ins.immediate8() & 7;
                let r = match pred {
                    0 => self.b.ins().fcmp(FloatCC::Equal, a, b),
                    1 => self.b.ins().fcmp(FloatCC::LessThan, a, b),
                    2 => self.b.ins().fcmp(FloatCC::LessThanOrEqual, a, b),
                    3 => {
                        let ord = self.b.ins().fcmp(FloatCC::Ordered, a, b);
                        self.b.ins().bnot(ord)
                    }
                    4 => self.b.ins().fcmp(FloatCC::NotEqual, a, b),
                    5 => {
                        let lt = self.b.ins().fcmp(FloatCC::LessThan, a, b);
                        self.b.ins().bnot(lt)
                    }
                    6 => {
                        let le = self.b.ins().fcmp(FloatCC::LessThanOrEqual, a, b);
                        self.b.ins().bnot(le)
                    }
                    _ => self.b.ins().fcmp(FloatCC::Ordered, a, b),
                };
                self.write_xmm_vec(d, r);
                return Ok(true);
            }
            Mnemonic::Cmpss => {
                let d = xmm_index(ins.op0_register()).unwrap();
                let a = self.read_xmm_f32(d);
                let b = self.read_op_f32(ins, 1);
                let pred = ins.immediate8() & 7;
                let cond = match pred {
                    0 => self.b.ins().fcmp(FloatCC::Equal, a, b),
                    1 => self.b.ins().fcmp(FloatCC::LessThan, a, b),
                    2 => self.b.ins().fcmp(FloatCC::LessThanOrEqual, a, b),
                    3 => self.b.ins().fcmp(FloatCC::Unordered, a, b),
                    4 => self.b.ins().fcmp(FloatCC::NotEqual, a, b),
                    5 => self.b.ins().fcmp(FloatCC::UnorderedOrGreaterThanOrEqual, a, b),
                    6 => self.b.ins().fcmp(FloatCC::UnorderedOrGreaterThan, a, b),
                    _ => self.b.ins().fcmp(FloatCC::Ordered, a, b),
                };
                let all1 = self.b.ins().iconst(types::I32, -1);
                let zero = self.b.ins().iconst(types::I32, 0);
                let bits = self.b.ins().select(cond, all1, zero);
                let res = self.b.ins().bitcast(types::F32, mf_bitcast(), bits);
                self.write_xmm_f32(d, res);
                return Ok(true);
            }
            Mnemonic::Addpd | Mnemonic::Subpd | Mnemonic::Mulpd | Mnemonic::Divpd => {
                let d = xmm_index(ins.op0_register()).unwrap();
                let a = self.read_xmm_vec(d, types::F64X2);
                let b = self.read_op_vec(ins, 1, types::F64X2);
                let r = match m {
                    Mnemonic::Addpd => self.b.ins().fadd(a, b),
                    Mnemonic::Subpd => self.b.ins().fsub(a, b),
                    Mnemonic::Mulpd => self.b.ins().fmul(a, b),
                    _ => self.b.ins().fdiv(a, b),
                };
                self.write_xmm_vec(d, r);
                return Ok(true);
            }
            Mnemonic::Sqrtpd => {
                let d = xmm_index(ins.op0_register()).unwrap();
                let b = self.read_op_vec(ins, 1, types::F64X2);
                let r = self.b.ins().sqrt(b);
                self.write_xmm_vec(d, r);
                return Ok(true);
            }

            // ---------------- Packed 128-bit Bitwise ----------------
            Mnemonic::Andps | Mnemonic::Andpd | Mnemonic::Pand => {
                let d = xmm_index(ins.op0_register()).unwrap();
                let a = self.read_xmm_vec(d, types::I64X2);
                let b = self.read_op_vec(ins, 1, types::I64X2);
                let r = self.b.ins().band(a, b);
                self.write_xmm_vec(d, r);
                return Ok(true);
            }
            Mnemonic::Andnps | Mnemonic::Andnpd | Mnemonic::Pandn => {
                let d = xmm_index(ins.op0_register()).unwrap();
                let a = self.read_xmm_vec(d, types::I64X2);
                let b = self.read_op_vec(ins, 1, types::I64X2);
                let na = self.b.ins().bnot(a);
                let r = self.b.ins().band(na, b);
                self.write_xmm_vec(d, r);
                return Ok(true);
            }
            Mnemonic::Orps | Mnemonic::Orpd | Mnemonic::Por => {
                let d = xmm_index(ins.op0_register()).unwrap();
                let a = self.read_xmm_vec(d, types::I64X2);
                let b = self.read_op_vec(ins, 1, types::I64X2);
                let r = self.b.ins().bor(a, b);
                self.write_xmm_vec(d, r);
                return Ok(true);
            }
            Mnemonic::Xorps | Mnemonic::Xorpd | Mnemonic::Pxor => {
                let d = xmm_index(ins.op0_register()).unwrap();
                if ins.op1_kind() == OpKind::Register && xmm_index(ins.op1_register()) == Some(d) {
                    let z = self.b.ins().iconst(types::I64, 0);
                    let zv = self.b.ins().splat(types::I64X2, z);
                    self.write_xmm_vec(d, zv);
                } else {
                    let a = self.read_xmm_vec(d, types::I64X2);
                    let b = self.read_op_vec(ins, 1, types::I64X2);
                    let r = self.b.ins().bxor(a, b);
                    self.write_xmm_vec(d, r);
                }
                return Ok(true);
            }

            // ---------------- Packed 128-bit Integer Add/Sub/Cmp (NEON) ----------------
            Mnemonic::Paddb | Mnemonic::Psubb | Mnemonic::Pcmpeqb | Mnemonic::Pcmpgtb => {
                let d = xmm_index(ins.op0_register()).unwrap();
                let a = self.read_xmm_vec(d, types::I8X16);
                let b = self.read_op_vec(ins, 1, types::I8X16);
                let r = match m {
                    Mnemonic::Paddb => self.b.ins().iadd(a, b),
                    Mnemonic::Psubb => self.b.ins().isub(a, b),
                    Mnemonic::Pcmpeqb => self.b.ins().icmp(IntCC::Equal, a, b),
                    _ => self.b.ins().icmp(IntCC::SignedGreaterThan, a, b),
                };
                self.write_xmm_vec(d, r);
                return Ok(true);
            }
            Mnemonic::Paddw | Mnemonic::Psubw | Mnemonic::Pcmpeqw | Mnemonic::Pcmpgtw => {
                let d = xmm_index(ins.op0_register()).unwrap();
                let a = self.read_xmm_vec(d, types::I16X8);
                let b = self.read_op_vec(ins, 1, types::I16X8);
                let r = match m {
                    Mnemonic::Paddw => self.b.ins().iadd(a, b),
                    Mnemonic::Psubw => self.b.ins().isub(a, b),
                    Mnemonic::Pcmpeqw => self.b.ins().icmp(IntCC::Equal, a, b),
                    _ => self.b.ins().icmp(IntCC::SignedGreaterThan, a, b),
                };
                self.write_xmm_vec(d, r);
                return Ok(true);
            }
            Mnemonic::Paddd | Mnemonic::Psubd | Mnemonic::Pcmpeqd | Mnemonic::Pcmpgtd => {
                let d = xmm_index(ins.op0_register()).unwrap();
                let a = self.read_xmm_vec(d, types::I32X4);
                let b = self.read_op_vec(ins, 1, types::I32X4);
                let r = match m {
                    Mnemonic::Paddd => self.b.ins().iadd(a, b),
                    Mnemonic::Psubd => self.b.ins().isub(a, b),
                    Mnemonic::Pcmpeqd => self.b.ins().icmp(IntCC::Equal, a, b),
                    _ => self.b.ins().icmp(IntCC::SignedGreaterThan, a, b),
                };
                self.write_xmm_vec(d, r);
                return Ok(true);
            }
            Mnemonic::Paddq | Mnemonic::Psubq => {
                let d = xmm_index(ins.op0_register()).unwrap();
                let a = self.read_xmm_vec(d, types::I64X2);
                let b = self.read_op_vec(ins, 1, types::I64X2);
                let r = if m == Mnemonic::Paddq {
                    self.b.ins().iadd(a, b)
                } else {
                    self.b.ins().isub(a, b)
                };
                self.write_xmm_vec(d, r);
                return Ok(true);
            }
            Mnemonic::Pminsw | Mnemonic::Pmaxsw | Mnemonic::Pmullw
            | Mnemonic::Paddsw | Mnemonic::Paddusw | Mnemonic::Psubsw | Mnemonic::Psubusw => {
                let d = xmm_index(ins.op0_register()).unwrap();
                let a = self.read_xmm_vec(d, types::I16X8);
                let b = self.read_op_vec(ins, 1, types::I16X8);
                let r = match m {
                    Mnemonic::Pminsw => self.b.ins().smin(a, b),
                    Mnemonic::Pmaxsw => self.b.ins().smax(a, b),
                    Mnemonic::Pmullw => self.b.ins().imul(a, b),
                    Mnemonic::Paddsw => self.b.ins().sadd_sat(a, b),
                    Mnemonic::Paddusw => self.b.ins().uadd_sat(a, b),
                    Mnemonic::Psubsw => self.b.ins().ssub_sat(a, b),
                    _ => self.b.ins().usub_sat(a, b),
                };
                self.write_xmm_vec(d, r);
                return Ok(true);
            }
            Mnemonic::Pminub | Mnemonic::Pmaxub
            | Mnemonic::Paddsb | Mnemonic::Paddusb | Mnemonic::Psubsb | Mnemonic::Psubusb => {
                let d = xmm_index(ins.op0_register()).unwrap();
                let a = self.read_xmm_vec(d, types::I8X16);
                let b = self.read_op_vec(ins, 1, types::I8X16);
                let r = match m {
                    Mnemonic::Pminub => self.b.ins().umin(a, b),
                    Mnemonic::Pmaxub => self.b.ins().umax(a, b),
                    Mnemonic::Paddsb => self.b.ins().sadd_sat(a, b),
                    Mnemonic::Paddusb => self.b.ins().uadd_sat(a, b),
                    Mnemonic::Psubsb => self.b.ins().ssub_sat(a, b),
                    _ => self.b.ins().usub_sat(a, b),
                };
                self.write_xmm_vec(d, r);
                return Ok(true);
            }
            Mnemonic::Pmovmskb | Mnemonic::Movmskps | Mnemonic::Movmskpd => {
                let g = gpr_info(ins.op0_register()).unwrap().0;
                let s = xmm_index(ins.op1_register()).unwrap();
                let ty = match m {
                    Mnemonic::Pmovmskb => types::I8X16,
                    Mnemonic::Movmskps => types::I32X4,
                    _ => types::I64X2,
                };
                let v = self.read_xmm_vec(s, ty);
                let mask = self.b.ins().vhigh_bits(types::I32, v);
                self.write_gpr32(g, mask);
                return Ok(true);
            }
            Mnemonic::Pextrw => {
                let g = gpr_info(ins.op0_register()).unwrap().0;
                let s = xmm_index(ins.op1_register()).unwrap();
                let lane = ins.immediate8() & 7;
                let v = self.read_xmm_vec(s, types::I16X8);
                let w16 = self.b.ins().extractlane(v, lane);
                let w32 = self.b.ins().uextend(types::I32, w16);
                self.write_gpr32(g, w32);
                return Ok(true);
            }
            Mnemonic::Pinsrw => {
                let d = xmm_index(ins.op0_register()).unwrap();
                let lane = ins.immediate8() & 7;
                let w16 = if ins.op1_kind() == OpKind::Memory {
                    let ptr = self.mem_host_ptr(ins);
                    self.b.ins().load(types::I16, mf_xmm(), ptr, 0)
                } else {
                    let g = gpr_info(ins.op1_register()).unwrap().0;
                    let g32 = self.read_gpr32(g);
                    self.b.ins().ireduce(types::I16, g32)
                };
                let v = self.read_xmm_vec(d, types::I16X8);
                let nv = self.b.ins().insertlane(v, w16, lane);
                self.write_xmm_vec(d, nv);
                return Ok(true);
            }
            Mnemonic::Punpcklbw | Mnemonic::Punpckhbw | Mnemonic::Punpcklwd | Mnemonic::Punpckhwd => {
                let d = xmm_index(ins.op0_register()).unwrap();
                let a = self.read_xmm_vec(d, types::I8X16);
                let b = self.read_op_vec(ins, 1, types::I8X16);
                let mask: [u8; 16] = match m {
                    Mnemonic::Punpcklbw => [0, 16, 1, 17, 2, 18, 3, 19, 4, 20, 5, 21, 6, 22, 7, 23],
                    Mnemonic::Punpckhbw => [8, 24, 9, 25, 10, 26, 11, 27, 12, 28, 13, 29, 14, 30, 15, 31],
                    Mnemonic::Punpcklwd => [0, 1, 16, 17, 2, 3, 18, 19, 4, 5, 20, 21, 6, 7, 22, 23],
                    _ => [8, 9, 24, 25, 10, 11, 26, 27, 12, 13, 28, 29, 14, 15, 30, 31],
                };
                let imm = self.b.func.dfg.immediates.push(mask.as_slice().into());
                let r = self.b.ins().shuffle(a, b, imm);
                self.write_xmm_vec(d, r);
                return Ok(true);
            }
            Mnemonic::Pshuflw | Mnemonic::Pshufhw => {
                let d = xmm_index(ins.op0_register()).unwrap();
                let src = self.read_op_vec(ins, 1, types::I8X16);
                let imm8 = ins.immediate8();
                let mut mask = [0u8; 16];
                if m == Mnemonic::Pshuflw {
                    for i in 0..4 {
                        let sel = ((imm8 >> (i * 2)) & 3) * 2;
                        mask[i * 2] = sel;
                        mask[i * 2 + 1] = sel + 1;
                    }
                    for i in 8..16 {
                        mask[i] = i as u8;
                    }
                } else {
                    for i in 0..8 {
                        mask[i] = i as u8;
                    }
                    for i in 0..4 {
                        let sel = 8 + ((imm8 >> (i * 2)) & 3) * 2;
                        mask[8 + i * 2] = sel;
                        mask[8 + i * 2 + 1] = sel + 1;
                    }
                }
                let imm = self.b.func.dfg.immediates.push(mask.as_slice().into());
                let r = self.b.ins().shuffle(src, src, imm);
                self.write_xmm_vec(d, r);
                return Ok(true);
            }
            Mnemonic::Pslldq | Mnemonic::Psrldq => {
                let d = xmm_index(ins.op0_register()).unwrap();
                let a = self.read_xmm_vec(d, types::I8X16);
                let n = ins.immediate8() as usize;
                let z8 = self.b.ins().iconst(types::I8, 0);
                let zv = self.b.ins().splat(types::I8X16, z8);
                let r = if n >= 16 {
                    zv
                } else {
                    let mut mask = [16u8; 16];
                    if m == Mnemonic::Pslldq {
                        for i in n..16 {
                            mask[i] = (i - n) as u8;
                        }
                    } else {
                        for i in 0..(16 - n) {
                            mask[i] = (i + n) as u8;
                        }
                    }
                    let imm = self.b.func.dfg.immediates.push(mask.as_slice().into());
                    self.b.ins().shuffle(a, zv, imm)
                };
                self.write_xmm_vec(d, r);
                return Ok(true);
            }
            Mnemonic::Psllw | Mnemonic::Pslld | Mnemonic::Psllq
            | Mnemonic::Psrlw | Mnemonic::Psrld | Mnemonic::Psrlq
            | Mnemonic::Psraw | Mnemonic::Psrad
                if ins.op1_kind() == OpKind::Immediate8 =>
            {
                let d = xmm_index(ins.op0_register()).unwrap();
                let sh = ins.immediate8() as i64;
                let (ty, bits) = match m {
                    Mnemonic::Psllw | Mnemonic::Psrlw | Mnemonic::Psraw => (types::I16X8, 16i64),
                    Mnemonic::Pslld | Mnemonic::Psrld | Mnemonic::Psrad => (types::I32X4, 32i64),
                    _ => (types::I64X2, 64i64),
                };
                let a = self.read_xmm_vec(d, ty);
                let r = if matches!(m, Mnemonic::Psraw | Mnemonic::Psrad) {
                    let clamped = sh.min(bits - 1);
                    let cnt = self.b.ins().iconst(types::I32, clamped);
                    self.b.ins().sshr(a, cnt)
                } else if sh >= bits {
                    let z = self.b.ins().iconst(types::I8, 0);
                    self.b.ins().splat(types::I8X16, z)
                } else {
                    let cnt = self.b.ins().iconst(types::I32, sh);
                    if matches!(m, Mnemonic::Psllw | Mnemonic::Pslld | Mnemonic::Psllq) {
                        self.b.ins().ishl(a, cnt)
                    } else {
                        self.b.ins().ushr(a, cnt)
                    }
                };
                self.write_xmm_vec(d, r);
                return Ok(true);
            }

            // ---------------- MXCSR ----------------
            Mnemonic::Ldmxcsr => {
                let ptr = self.mem_host_ptr(ins);
                let v = self.b.ins().load(types::I32, mf_xmm(), ptr, 0);
                self.b.ins().store(mf_trusted(), v, self.cpu, OFF_MXCSR);
                return Ok(true);
            }
            Mnemonic::Stmxcsr => {
                let v = self.b.ins().load(types::I32, mf_trusted(), self.cpu, OFF_MXCSR);
                let ptr = self.mem_host_ptr(ins);
                self.b.ins().store(mf_xmm(), v, ptr, 0);
                return Ok(true);
            }

            // ---------------- Auxiliary SSE/SSE2 ops -> Rust helper ----------------
            _ => {}
        }

        // Dispatch remaining SSE/SSE2 ops to `ac_jit_sse_op`.
        let sse_op = match m {
            Mnemonic::Packsswb => SSE_PACKSSWB,
            Mnemonic::Packssdw => SSE_PACKSSDW,
            Mnemonic::Packuswb => SSE_PACKUSWB,
            Mnemonic::Pmaddwd => SSE_PMADDWD,
            Mnemonic::Pmullw => SSE_PMULLW,
            Mnemonic::Pmulhw => SSE_PMULHW,
            Mnemonic::Pmulhuw => SSE_PMULHUW,
            Mnemonic::Pmuludq => SSE_PMULUDQ,
            Mnemonic::Psadbw => SSE_PSADBW,
            Mnemonic::Pavgb => SSE_PAVGB,
            Mnemonic::Pavgw => SSE_PAVGW,
            Mnemonic::Pminsw => SSE_PMINSW,
            Mnemonic::Pmaxsw => SSE_PMAXSW,
            Mnemonic::Pminub => SSE_PMINUB,
            Mnemonic::Pmaxub => SSE_PMAXUB,
            Mnemonic::Paddsb => SSE_PADDSB,
            Mnemonic::Paddsw => SSE_PADDSW,
            Mnemonic::Paddusb => SSE_PADDUSB,
            Mnemonic::Paddusw => SSE_PADDUSW,
            Mnemonic::Psubsb => SSE_PSUBSB,
            Mnemonic::Psubsw => SSE_PSUBSW,
            Mnemonic::Psubusb => SSE_PSUBUSB,
            Mnemonic::Psubusw => SSE_PSUBUSW,
            Mnemonic::Psllw => SSE_PSLLW,
            Mnemonic::Pslld => SSE_PSLLD,
            Mnemonic::Psllq => SSE_PSLLQ,
            Mnemonic::Pslldq => SSE_PSLLDQ,
            Mnemonic::Psrlw => SSE_PSRLW,
            Mnemonic::Psrld => SSE_PSRLD,
            Mnemonic::Psrlq => SSE_PSRLQ,
            Mnemonic::Psrldq => SSE_PSRLDQ,
            Mnemonic::Psraw => SSE_PSRAW,
            Mnemonic::Psrad => SSE_PSRAD,
            Mnemonic::Pshuflw => SSE_PSHUFLW,
            Mnemonic::Pshufhw => SSE_PSHUFHW,
            Mnemonic::Punpcklbw => SSE_PUNPCKLBW,
            Mnemonic::Punpckhbw => SSE_PUNPCKHBW,
            Mnemonic::Punpcklwd => SSE_PUNPCKLWD,
            Mnemonic::Punpckhwd => SSE_PUNPCKHWD,
            Mnemonic::Pmovmskb => SSE_PMOVMSKB,
            Mnemonic::Movmskps => SSE_MOVMSKPS,
            Mnemonic::Movmskpd => SSE_MOVMSKPD,
            Mnemonic::Pinsrw => SSE_PINSRW,
            Mnemonic::Pextrw => SSE_PEXTRW,
            Mnemonic::Cmppd => SSE_CMPPD,
            Mnemonic::Cmpsd => {
                let is_sse = ins.op_count() >= 3 && ins.op0_kind() == OpKind::Register && xmm_index(ins.op0_register()).is_some();
                if !is_sse {
                    return Ok(false);
                }
                SSE_CMPSD
            }
            Mnemonic::Cvtps2dq => SSE_CVTPS2DQ,
            Mnemonic::Cvttps2dq => SSE_CVTTPS2DQ,
            Mnemonic::Cvtdq2pd => SSE_CVTDQ2PD,
            Mnemonic::Cvtpd2dq => SSE_CVTPD2DQ,
            Mnemonic::Cvttpd2dq => SSE_CVTTPD2DQ,
            Mnemonic::Maskmovdqu => SSE_MASKMOVDQU,
            Mnemonic::Fxsave => SSE_FXSAVE,
            Mnemonic::Fxrstor => SSE_FXRSTOR,
            Mnemonic::Haddps => SSE_HADDPS,
            Mnemonic::Haddpd => SSE_HADDPD,
            Mnemonic::Hsubps => SSE_HSUBPS,
            Mnemonic::Hsubpd => SSE_HSUBPD,
            _ => return Ok(false),
        };

        let dst: u32;
        let mut src = 0u32;
        let mut src_is_mem = false;
        let mut src_is_imm = false;
        let mut imm = 0u8;
        let mut ea = self.b.ins().iconst(types::I32, 0);
        let mut sync_gpr = None;
        let mut read_gpr = None;

        if matches!(m, Mnemonic::Fxsave | Mnemonic::Fxrstor) {
            ea = self.compute_ea32(ins);
            let tag = pack_mmx(sse_op, 0, 0, true, false, 0);
            self.call_mmx_or_sse(HelperId::SseOp, tag, ea, None, None);
            return Ok(true);
        }

        if matches!(m, Mnemonic::Pmovmskb | Mnemonic::Movmskps | Mnemonic::Movmskpd | Mnemonic::Pextrw) {
            let g = gpr_info(ins.op0_register()).unwrap().0;
            dst = g as u32;
            sync_gpr = Some(g);
            src = xmm_index(ins.op1_register()).unwrap() as u32;
            if ins.op_count() >= 3 && ins.op2_kind() == OpKind::Immediate8 {
                imm = ins.immediate8();
            }
        } else if m == Mnemonic::Pinsrw {
            dst = xmm_index(ins.op0_register()).unwrap() as u32;
            imm = ins.immediate8();
            if ins.op1_kind() == OpKind::Memory {
                src_is_mem = true;
                ea = self.compute_ea32(ins);
            } else {
                let g = gpr_info(ins.op1_register()).unwrap().0;
                src = g as u32;
                read_gpr = Some(g);
            }
        } else if m == Mnemonic::Maskmovdqu {
            dst = xmm_index(ins.op0_register()).unwrap() as u32;
            src = xmm_index(ins.op1_register()).unwrap() as u32;
            read_gpr = Some(7); // EDI
        } else {
            dst = xmm_index(ins.op0_register()).unwrap() as u32;
            if ins.op_count() >= 2 {
                match ins.op1_kind() {
                    OpKind::Memory => {
                        src_is_mem = true;
                        ea = self.compute_ea32(ins);
                    }
                    OpKind::Register => {
                        src = xmm_index(ins.op1_register()).unwrap() as u32;
                    }
                    OpKind::Immediate8 => {
                        src_is_imm = true;
                        imm = ins.immediate8();
                    }
                    _ => {}
                }
            }
            if ins.op_count() >= 3 && ins.op2_kind() == OpKind::Immediate8 {
                imm = ins.immediate8();
            }
        }

        let tag = pack_mmx(sse_op, dst, src, src_is_mem, src_is_imm, imm);
        self.call_mmx_or_sse(HelperId::SseOp, tag, ea, sync_gpr, read_gpr);
        Ok(true)
    }
}
