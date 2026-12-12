//! ARM (A32) instruction decoding.

use super::inst::*;
use super::thumb::ends_block;

fn bits(v: u32, hi: u32, lo: u32) -> u32 {
    (v >> lo) & ((1u32 << (hi - lo + 1)) - 1)
}

fn imm_shift(ty: u32, imm5: u32) -> (Sh, u8) {
    match ty {
        0 => (Sh::Lsl, imm5 as u8),
        1 => (Sh::Lsr, if imm5 == 0 { 32 } else { imm5 as u8 }),
        2 => (Sh::Asr, if imm5 == 0 { 32 } else { imm5 as u8 }),
        _ => {
            if imm5 == 0 {
                (Sh::Rrx, 1)
            } else {
                (Sh::Ror, imm5 as u8)
            }
        }
    }
}

pub fn decode(w: u32, pc: u32) -> Inst {
    use Inst::*;
    let rn = bits(w, 19, 16) as u8;
    let rd = bits(w, 15, 12) as u8;
    if w & 0x0fff_fff0 == 0x012f_ff10 {
        return Bx {
            rm: (w & 0xf) as u8,
        };
    }
    if w & 0x0fff_fff0 == 0x012f_ff30 {
        return BlxReg {
            rm: (w & 0xf) as u8,
        };
    }
    let rm = (w & 15) as u8;
    let rs = bits(w, 11, 8) as u8;
    let link = w & (1 << 20) != 0;
    match w & 0x0ff0_0000 {
        0x0300_0000 => {
            let imm = (u32::from(rn) << 12) | (w & 0xfff);
            return Alu {
                op: self::Alu::Mov,
                s: false,
                rd,
                rn: 0,
                op2: Op2::Imm(imm),
            };
        }
        0x0340_0000 => {
            let imm = (u16::from(rn) << 12) | (w & 0xfff) as u16;
            return Movt { rd, imm };
        }
        _ => {}
    }
    if w & 0x0fff_0ff0 == 0x016f_0f10 {
        return Clz { rd, rm };
    }
    if w & 0x0f80_00f0 == 0x0080_0090 {
        let k = match bits(w, 22, 21) {
            0 => self::MulL::Umull,
            1 => self::MulL::Umlal,
            2 => self::MulL::Smull,
            _ => self::MulL::Smlal,
        };
        return MulL {
            k,
            lo: rd,
            hi: rn,
            rn: rm,
            rm: rs,
        };
    }
    if w & 0x0fc0_00f0 == 0x0000_0090 {
        return if w & (1 << 21) == 0 {
            Mul {
                s: link,
                rd: rn,
                rn: rm,
                rm: rs,
            }
        } else {
            Mla {
                rd: rn,
                rn: rm,
                rm: rs,
                ra: rd,
                sub: false,
            }
        };
    }
    if w & 0x0ff0_00f0 == 0x0060_0090 {
        return Mla {
            rd: rn,
            rn: rm,
            rm: rs,
            ra: rd,
            sub: true,
        };
    }
    let halfword_mul = w & 0x0ff0_0090;
    if matches!(halfword_mul, 0x0100_0080 | 0x0160_0080) {
        return SmulXY {
            rd: rn,
            rn: rm,
            rm: rs,
            nt: w & 0x20 != 0,
            mt: w & 0x40 != 0,
            ra: if halfword_mul == 0x0100_0080 { rd } else { 15 },
        };
    }
    if w & 0x0e00_0090 == 0x0000_0090 {
        let pre = w & (1 << 24) != 0;
        let add = w & (1 << 23) != 0;
        let wb = w & (1 << 21) != 0 || !pre;
        let a = if w & (1 << 22) == 0 {
            Addr::Reg {
                rn,
                rm,
                shift: Sh::Lsl,
                amount: 0,
                add,
                pre,
                wb,
            }
        } else {
            let imm = ((w >> 4) & 0xf0 | (w & 15)) as i32;
            Addr::Imm {
                rn,
                off: if add { imm } else { -imm },
                pre,
                wb,
            }
        };
        return match (link, bits(w, 6, 5)) {
            (false, 1) => St {
                sz: Sz::H,
                rt: rd,
                a,
            },
            (true, 1) => Ld {
                sz: Sz::H,
                rt: rd,
                a,
            },
            (true, 2) => Ld {
                sz: Sz::Sb,
                rt: rd,
                a,
            },
            (true, 3) => Ld {
                sz: Sz::Sh,
                rt: rd,
                a,
            },
            (false, 2) if rd < 15 => Ldrd {
                rt: rd,
                rt2: rd + 1,
                a,
            },
            (false, 3) if rd < 15 => Strd {
                rt: rd,
                rt2: rd + 1,
                a,
            },
            _ => Invalid(w),
        };
    }
    if w & 0x0f80_03f0 == 0x0680_0070 {
        let k = match bits(w, 22, 20) {
            2 => ExtK::Sxtb,
            3 => ExtK::Sxth,
            6 => ExtK::Uxtb,
            7 => ExtK::Uxth,
            _ => return Invalid(w),
        };
        return Ext {
            k,
            rd,
            rn,
            rm,
            rot: bits(w, 11, 10) as u8 * 8,
        };
    }
    if w & 0x0fa0_0070 == 0x07a0_0050 {
        return Bfx {
            signed: w & (1 << 22) == 0,
            rd,
            rn: rm,
            lsb: bits(w, 11, 7) as u8,
            width: bits(w, 20, 16) as u8 + 1,
        };
    }
    if w & 0x0fe0_0070 == 0x07c0_0010 {
        let lsb = bits(w, 11, 7) as u8;
        let msb = bits(w, 20, 16) as u8;
        return if msb < lsb {
            Invalid(w)
        } else {
            Bfi {
                rd,
                rn: rm,
                lsb,
                width: msb - lsb + 1,
            }
        };
    }
    if matches!(bits(w, 27, 25), 6 | 7) && matches!(bits(w, 11, 8), 10 | 11) {
        return super::thumb::decode_vfp(w, pc + 4);
    }
    if w >> 28 == 15 && w & 0x0d70_f000 == 0x0550_f000 {
        return Nop;
    }
    match bits(w, 27, 25) {
        0b000 | 0b001 => {
            let imm = bits(w, 25, 25) != 0;
            if !imm && (w & 0x90) == 0x90 {
                return Invalid(w);
            }
            let opc = bits(w, 24, 21);
            let s = bits(w, 20, 20) != 0;
            let op2 = if imm {
                let rot = bits(w, 11, 8) * 2;
                let v = (w & 0xff).rotate_right(rot);
                if rot == 0 {
                    Op2::Imm(v)
                } else {
                    Op2::ImmC(v, v >> 31 != 0)
                }
            } else if bits(w, 4, 4) == 0 {
                let (sh, amt) = imm_shift(bits(w, 6, 5), bits(w, 11, 7));
                if sh == Sh::Lsl && amt == 0 {
                    Op2::Reg((w & 0xf) as u8)
                } else {
                    Op2::Shift((w & 0xf) as u8, sh, amt)
                }
            } else {
                let sh = match bits(w, 6, 5) {
                    0 => Sh::Lsl,
                    1 => Sh::Lsr,
                    2 => Sh::Asr,
                    _ => Sh::Ror,
                };
                Op2::ShiftReg((w & 0xf) as u8, sh, bits(w, 11, 8) as u8)
            };
            let op = match opc {
                0 => self::Alu::And,
                1 => self::Alu::Eor,
                2 => self::Alu::Sub,
                3 => self::Alu::Rsb,
                4 => self::Alu::Add,
                5 => self::Alu::Adc,
                6 => self::Alu::Sbc,
                7 => self::Alu::Rsc,
                8 => self::Alu::Tst,
                9 => self::Alu::Teq,
                10 => self::Alu::Cmp,
                11 => self::Alu::Cmn,
                12 => self::Alu::Orr,
                13 => self::Alu::Mov,
                14 => self::Alu::Bic,
                _ => self::Alu::Mvn,
            };
            if matches!(
                op,
                self::Alu::Tst | self::Alu::Teq | self::Alu::Cmp | self::Alu::Cmn
            ) && !s
            {
                return Invalid(w);
            }
            let rn = if rn == 15 && !matches!(op, self::Alu::Mov | self::Alu::Mvn) {
                // PC-relative: resolve operand at execution via r15 (set to pc+8)
                15
            } else {
                rn
            };
            let _ = pc;
            Alu { op, s, rd, rn, op2 }
        }
        0b010 | 0b011 => {
            let reg = bits(w, 25, 25) != 0;
            if reg && bits(w, 4, 4) != 0 {
                return Invalid(w);
            }
            let p = bits(w, 24, 24) != 0;
            let u = bits(w, 23, 23) != 0;
            let b = bits(w, 22, 22) != 0;
            let wb = bits(w, 21, 21) != 0 || !p;
            let l = bits(w, 20, 20) != 0;
            let a = if reg {
                let (shift, amount) = imm_shift(bits(w, 6, 5), bits(w, 11, 7));
                Addr::Reg {
                    rn,
                    rm,
                    shift,
                    amount,
                    add: u,
                    pre: p,
                    wb,
                }
            } else {
                let imm = (w & 0xfff) as i32;
                Addr::Imm {
                    rn,
                    off: if u { imm } else { -imm },
                    pre: p,
                    wb,
                }
            };
            let sz = if b { Sz::B } else { Sz::W };
            if l {
                Ld { sz, rt: rd, a }
            } else {
                St { sz, rt: rd, a }
            }
        }
        0b100 => {
            let p = bits(w, 24, 24) != 0;
            let u = bits(w, 23, 23) != 0;
            let wb = bits(w, 21, 21) != 0;
            let l = bits(w, 20, 20) != 0;
            let list = (w & 0xffff) as u16;
            if l {
                Ldm {
                    rn,
                    list,
                    wb,
                    pre: p,
                    up: u,
                }
            } else {
                Stm {
                    rn,
                    list,
                    wb,
                    pre: p,
                    up: u,
                }
            }
        }
        0b101 => {
            let off = (((w & 0xff_ffff) << 8) as i32 >> 6) as u32;
            let target = pc.wrapping_add(8).wrapping_add(off);
            if bits(w, 31, 28) == 0xf {
                // BLX imm (to Thumb)
                let h = bits(w, 24, 24) << 1;
                return BlxImm {
                    target: target.wrapping_add(h) | 1,
                };
            }
            if bits(w, 24, 24) != 0 {
                Bl { target }
            } else {
                B { target }
            }
        }
        _ => Invalid(w),
    }
}

pub fn decode_block(fetch: &dyn Fn(u32) -> u32, start: u32, max: usize) -> Block {
    let mut insts = Vec::new();
    let mut pc = start;
    loop {
        let w = fetch(pc);
        let cond = (w >> 28) as u8;
        let inst = decode(w, pc);
        let cond = if cond == 15 { COND_AL } else { cond };
        insts.push(Decoded { inst, cond, pc });
        pc += 4;
        if ends_block(&inst) || insts.len() >= max {
            break;
        }
    }
    Block {
        insts,
        end: pc,
        arm: true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_playbook_halfword_multiply() {
        assert!(matches!(
            decode(0xe1600280, 0x10881c),
            Inst::SmulXY {
                rd: 0,
                rn: 0,
                rm: 2,
                nt: false,
                mt: false,
                ra: 15
            }
        ));
    }

    #[test]
    fn decodes_increment_before_load() {
        assert!(matches!(
            decode(0xe9920003, 0x179994),
            Inst::Ldm {
                rn: 2,
                list: 3,
                wb: false,
                pre: true,
                up: true
            }
        ));
    }
}
