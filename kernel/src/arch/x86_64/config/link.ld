OUTPUT_FORMAT("elf64-x86-64")
ENTRY(start)

KERNEL_VIRT_BASE = 0xFFFFFFFF80000000;

SECTIONS
{
    . = KERNEL_VIRT_BASE;
    .init : ALIGN(4K)
    {
        // Constructors of the per-CPU variables, run on each CPU when its
        // per-CPU area is set up. Since per-CPU data are only initialized
        // during the boot process (Kiwi does not support hot-plugging of
        // CPUs), we can put the constructors in the .init section, which will
        // be discarded after the initialization is complete.
        . = ALIGN(8);
        __percpu_ctors_start = .;
        *(.percpu.ctors*)
        __percpu_ctors_end = .;

        *(.init.text*)
        *(.init.data*)
    }

    /*
     * The template of the per-CPU variables. It is never read nor written: only
     * the offsets of the variables in it are used, to find them in the
     * per-CPU area of each CPU. Its alignment is the largest one of the
     * variables (at most a page, as checked by `#[per_cpu]`): the per-CPU
     * areas are aligned like it, so that the variables are aligned in each one.
     * The section itself must not be aligned explicitly, which would change
     * `ALIGNOF`: only the location counter is moved to a new page before it,
     * because its segment cannot share a page with the one of `.init`, whose
     * permissions differ.
     *
     * The architecture-specific header (`arch::target::percpu`) comes first,
     * at offset 0, where the assembly code expects it.
     */
    . = ALIGN(4K);
    .percpu :
    {
        __percpu_start = .;
        KEEP(*(.data.percpu.header))
        __percpu_header_end = .;
        *(.data.percpu*)
        __percpu_end = .;
    }

    __percpu_align = ALIGNOF(.percpu);
    ASSERT(__percpu_header_end > __percpu_start, "The per-CPU header is missing")
    ASSERT(__percpu_align <= 4K, "A per-CPU variable is aligned on more than a page")

    .text : ALIGN(4K)
    {
        *(.text*)
    }

    .data : ALIGN(4K)
    {

        *(.data*)
    }

    .rodata : ALIGN(4K)
    {
        __rodata_start = .;
        *(.rodata*)
        __rodata_end = .;
    }

    .bss (NOLOAD) : ALIGN(4K)
    {
        // The per-CPU area of the bootstrap processor, set up as the first
        // action of the kernel, before any allocator exists. It comes first,
        // where the page alignment of the section covers the one of the
        // per-CPU section without any padding.
        __percpu_bsp = .;
        . += SIZEOF(.percpu);
        *(.bss*)
    }

    _end = .;

    /DISCARD/ :
    {
        *(.fini_array*)
        *(.eh_frame*)
        *(.comment)
        *(.note*)
    }
}
