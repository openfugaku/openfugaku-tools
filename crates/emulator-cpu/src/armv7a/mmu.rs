//! ARMv7-A stage-1, short-descriptor page table walks.
use crate::Access;

pub struct Mmu {
    pub sctlr: u32,
    ttbcr: u32,
    ttbr0: u32,
    ttbr1: u32,
    dacr: u32,
    fcse: u32,
    pub user: bool,
}
impl Mmu {
    pub fn read(
        mut cp15: impl FnMut(u32, u32, u32) -> Result<u32, String>,
        cpsr: u32,
    ) -> Result<Self, String> {
        let sctlr = cp15(1, 0, 0)?;
        let ttbcr = cp15(2, 0, 2)?;
        if sctlr & 1 == 0 || sctlr & (1 << 23) == 0 || ttbcr & (1 << 31) != 0 {
            return Err("ARMv7 walk requires an enabled short-descriptor MMU".into());
        }
        if sctlr & (1 << 25) != 0 {
            return Err("Big-endian ARM page-table walks are unsupported".into());
        }
        Ok(Self {
            sctlr,
            ttbcr,
            ttbr0: cp15(2, 0, 0)?,
            ttbr1: cp15(2, 0, 1)?,
            dacr: cp15(3, 0, 0)?,
            fcse: cp15(13, 0, 0)? & 0xfe00_0000,
            user: cpsr & 31 == 0x10,
        })
    }

    /// Read descriptors from physical RAM. The nested error is the short-
    /// descriptor fault status, including the domain in `FSR[7:4]`.
    pub fn translate(
        &self,
        address: u32,
        access: Access,
        user: bool,
        mut table_word: impl FnMut(u32) -> Result<u32, String>,
    ) -> Result<Result<u64, u32>, String> {
        let address = if address < 0x02000000 {
            address.wrapping_add(self.fcse)
        } else {
            address
        };
        let n = self.ttbcr & 7;
        let upper = n != 0 && address >> (32 - n) != 0;
        let (table, disabled) = if upper {
            (self.ttbr1 & 0xffffc000, self.ttbcr & (1 << 5) != 0)
        } else {
            (self.ttbr0 & (!0u32 << (14 - n)), self.ttbcr & (1 << 4) != 0)
        };
        if disabled {
            return Ok(Err(5));
        }
        let first = table_word(
            table | ((address >> 18) & if upper { 0x3ffc } else { (0x3fff >> n) & !3 }),
        )?;
        if first & 3 == 0 {
            return Ok(Err(5));
        }
        let page = first & 3 == 1;
        let domain = if !page && first & (1 << 18) != 0 {
            0
        } else {
            (first >> 5) & 15
        };
        let domain_access = (self.dacr >> (2 * domain)) & 3;
        let encode = |section, page_code| (if page { page_code } else { section }) | (domain << 4);
        if matches!(domain_access, 0 | 2) {
            return Ok(Err(encode(9, 11)));
        }
        let (ap, xn, pxn, physical) = if page {
            let second = table_word((first & 0xfffffc00) | ((address >> 10) & 0x3fc))?;
            if second & 3 == 0 {
                return Ok(Err(encode(5, 7)));
            }
            let large = second & 3 == 1;
            let (xn, mask) = if large {
                (second & (1 << 15) != 0, 0xffff)
            } else {
                (second & 1 != 0, 0xfff)
            };
            (
                ((second >> 4) & 3) | ((second >> 7) & 4),
                xn,
                first & 4 != 0,
                u64::from((second & !mask) | (address & mask)),
            )
        } else {
            let at = u64::from(address);
            let physical = if first & (1 << 18) != 0 {
                // Supersections assemble the extended PA from two fields.
                (u64::from(first & 0x00f0_0000) << 12)
                    | (u64::from(first & 0x0000_01e0) << 31)
                    | u64::from(first & 0xff00_0000)
                    | (at & 0xff_ffff)
            } else {
                u64::from(first & 0xfff0_0000) | (at & 0xf_ffff)
            };
            (
                ((first >> 10) & 3) | ((first >> 13) & 4),
                first & 16 != 0,
                first & 1 != 0,
                physical,
            )
        };
        // Manager domains bypass access-flag and permission checks.
        if domain_access == 3 {
            return Ok(Ok(physical));
        }
        if access == Access::Fetch && (xn || (pxn && !user)) {
            return Ok(Err(encode(13, 15)));
        }
        let afe = self.sctlr & (1 << 29) != 0;
        if afe && ap & 1 == 0 {
            return Ok(Err(encode(3, 6)));
        }
        let (read, write) = match if afe { ap | 1 } else { ap } {
            1 => (!user, !user),
            2 => (true, !user),
            3 => (true, true),
            5 => (!user, false),
            6 | 7 => (true, false),
            _ => (false, false),
        };
        let allowed = match access {
            Access::Read | Access::Fetch => read,
            Access::Write => write,
        };
        Ok(if allowed {
            Ok(physical)
        } else {
            Err(encode(13, 15))
        })
    }
}

/// The 32-bit PAR an ATS1C* operation leaves (short-descriptor format, no
/// memory attribute fields), from the walk's result and the first-level
/// descriptor it read (`None` with the MMU off). Success holds `PA[31:12]`, or
/// `PA[31:24]` and SS for a supersection, and NS when the core is Non-secure or
/// the descriptor's NS bit is set; a fault holds FS and F.
pub fn short_descriptor_par(
    walked: Result<u64, u32>,
    first_level: Option<u32>,
    non_secure: bool,
) -> u32 {
    match walked {
        Ok(physical) => {
            let (supersection, descriptor_ns) = match first_level {
                Some(first) if first & 3 == 1 => (false, first & (1 << 3) != 0),
                Some(first) => (first & (1 << 18) != 0, first & (1 << 19) != 0),
                None => (false, false),
            };
            let address = if supersection {
                ((physical as u32) & 0xff00_0000) | ((((physical >> 32) & 0xff) as u32) << 16) | 2
            } else {
                (physical as u32) & 0xffff_f000
            };
            address | (u32::from(non_secure || descriptor_ns) << 9)
        }
        Err(status) => ((status & (1 << 10)) >> 5) | ((status & 15) << 1) | 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lower_table_base_and_index_follow_ttbcr_n() {
        let mmu = Mmu::read(
            |crn, crm, opc2| {
                Ok(match (crn, crm, opc2) {
                    (1, 0, 0) => (1 << 23) | 1,
                    (2, 0, 0) => 0x6000,
                    (2, 0, 2) => 1,
                    (3, 0, 0) => 1,
                    _ => 0,
                })
            },
            0x13,
        )
        .unwrap();

        let read = |address| {
            assert_eq!(address, 0x6004);
            Ok(0x3000_0000 | (3 << 10) | 2)
        };
        assert_eq!(
            mmu.translate(0x0018_0123, Access::Read, false, read)
                .unwrap(),
            Ok(0x3008_0123)
        );
        assert_eq!(
            mmu.translate(0x0018_0123, Access::Fetch, false, |a| Ok(read(a)? | 16))
                .unwrap(),
            Err(13)
        );
    }

    #[test]
    fn supersection_translates_40_bit_physical_address_and_par() {
        let mmu = Mmu::read(
            |crn, crm, opc2| {
                Ok(match (crn, crm, opc2) {
                    (1, 0, 0) => (1 << 23) | 1,
                    (2, 0, 0) => 0x4000,
                    (3, 0, 0) => 1,
                    _ => 0,
                })
            },
            0x13,
        )
        .unwrap();

        // PA 0x1_6b00_0000: PA[31:24]=0x6b, PA[35:32]=0x1 (bits 23:20), PA[39:36]=0x0 (bits 8:5),
        // supersection bit 18, AP=11 (RW), section descriptor (bits 1:0 = 2).
        let entry_5gib = 0x6b00_0000 | (1 << 20) | (1 << 18) | (3 << 10) | 2;
        let va = 0xe700_1234u32;
        let read_entry = |entry| {
            move |address| {
                assert_eq!(address, 0x4000 + ((va >> 20) * 4));
                Ok(entry)
            }
        };
        let pa = mmu
            .translate(va, Access::Write, false, read_entry(entry_5gib))
            .unwrap();
        assert_eq!(pa, Ok(0x1_6b00_1234));
        assert_eq!(
            short_descriptor_par(pa, Some(entry_5gib), false),
            0x6b01_0002
        );

        // PA 0x21_6b00_0000: PA[39:36]=0x2 (bits 8:5), PA[35:32]=0x1 (bits 23:20).
        let entry_40bit = entry_5gib | (2 << 5);
        let pa40 = mmu
            .translate(va, Access::Read, false, read_entry(entry_40bit))
            .unwrap();
        assert_eq!(pa40, Ok(0x21_6b00_1234));
        assert_eq!(
            short_descriptor_par(pa40, Some(entry_40bit), false),
            0x6b21_0002
        );
    }
}
