use crate::arch::addr::{AllMemory, Kernel, Physical, Virtual};

/// Translate a physical address to a virtual address. This is only possible if
/// the physical address is mapped into the kernel's virtual address space.
///
/// If the physical address is not mapped, this function returns `None`.
#[must_use]
pub fn translate(physical: Physical<AllMemory>) -> Option<Virtual<Kernel>> {
    crate::arch::target::page::translate(physical)
}

/// Translate a virtual address to a physical address if the virtual address
/// belongs to the HHDM (High Half Direct Mapping).
///
/// If the virtual address does not belong to the HHDM, this function returns
/// `None`.
#[must_use]
pub fn from_hhdm(address: Virtual<Kernel>) -> Option<Physical<AllMemory>> {
    crate::arch::target::page::from_hhdm(address)
}

/// Check if a virtual address belongs to the HHDM (High Half Direct Mapping).
#[must_use]
pub fn in_hhdm(address: Virtual<Kernel>) -> bool {
    crate::arch::target::page::in_hhdm(address)
}

/// Tests of the direct mapping of the physical memory in the kernel address
/// space (HHDM, set up by the bootloader). The mapping is linear: a physical
/// address `p` is mapped at `base + p`, and the translation in both
/// directions must be consistent.
#[cfg(test)]
mod tests {
    use crate::{
        arch::{
            addr::{AllMemory, Kernel, Physical, Virtual},
            page,
        },
        test::ktest,
    };

    fn physical(address: usize) -> Physical<AllMemory> {
        Physical::new(address)
    }

    #[ktest]
    fn translation_is_linear() {
        let base = page::translate(physical(0)).expect("Physical address 0 is not mapped");
        for address in [0x1000, 0x12_3456, 0x1_0000_0000] {
            let mapped = page::translate(physical(address)).unwrap();
            assert_eq!(mapped.as_usize() - base.as_usize(), address);
        }
    }

    #[ktest]
    fn translation_round_trips() {
        for address in [0, 0x1000, 0xABCDE, 0x7FFF_F000] {
            let mapped = page::translate(physical(address)).unwrap();
            assert!(page::in_hhdm(mapped));
            assert_eq!(page::from_hhdm(mapped), Some(physical(address)));
        }
    }

    #[ktest]
    fn addresses_outside_of_the_direct_mapping_are_rejected() {
        let base = page::translate(physical(0)).unwrap();
        // The kernel image is not in the direct mapping.
        let kernel_image = Virtual::<Kernel>::new(0xFFFF_FFFF_8000_0000);
        assert!(!page::in_hhdm(kernel_image));
        assert_eq!(page::from_hhdm(kernel_image), None);
        if let Some(below) = Virtual::<Kernel>::try_new(base.as_usize().wrapping_sub(1)) {
            assert!(!page::in_hhdm(below));
        }
    }

    #[ktest]
    fn physical_addresses_beyond_the_mapping_are_not_translated() {
        // The highest physical address cannot be mapped in a 47-bit half of the
        // address space.
        assert_eq!(page::translate(physical((1 << 52) - 1)), None);
    }
}
