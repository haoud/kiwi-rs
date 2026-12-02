//! The commands of the console that inspect the state of the kernel: its
//! interrupts, its memory allocators and its memory.

// All the handlers must have the signature of `command::Handler`, even those
// that never fail.
#![allow(clippy::unnecessary_wraps)]
use core::fmt::Write;

use alloc::format;
use console::{
    command::{Context, Error},
    format::{Bytes, Count, Nanos},
    theme,
};

use crate::{
    arch::{
        self,
        addr::{Kernel, PAGE_SIZE, Physical, Virtual},
        irq_stats,
    },
    mm::{
        buddy, heap,
        page::{self, Page},
    },
};

/// Displays the number of interrupts handled by each CPU for each source
/// since the boot, with the average and longest durations of their handlers.
pub fn irq(ctx: &mut Context<'_>, args: &[&str]) -> Result<(), Error> {
    if !args.is_empty() {
        return Err(Error::Usage);
    }

    ctx.out.write_colored(
        theme::INFO,
        format_args!(
            "{:<5}{:<10}{:>12}{:>12}{:>12}\n",
            "CPU", "SOURCE", "COUNT", "AVERAGE", "LONGEST"
        ),
    );
    let mut total = 0;
    for irq in irq_stats::snapshot() {
        let average = irq.total_ns.checked_div(irq.count).unwrap_or(0);
        _ = writeln!(
            ctx.out,
            "{:<5}{:<10}{:>12}{:>12}{:>12}",
            irq.cpu,
            irq.source.name(),
            irq.count,
            Nanos(average),
            Nanos(irq.max_ns)
        );
        total += irq.count;
    }
    _ = writeln!(ctx.out, "{total} interrupt(s) since boot");

    let frequency = arch::time::timestamp_frequency();
    ctx.out.write_colored(
        theme::MUTED,
        format_args!(
            "Durations measured with the TSC at {}.{} MHz\n",
            frequency / 1_000_000,
            frequency / 100_000 % 10
        ),
    );
    Ok(())
}

/// Displays the usage of the kernel heap: its totals, then the objects of
/// each size class and the large allocations served by the buddy allocator.
pub fn heap(ctx: &mut Context<'_>, args: &[&str]) -> Result<(), Error> {
    if !args.is_empty() {
        return Err(Error::Usage);
    }

    let stats = heap::statistics();
    let live = stats.allocations.wrapping_sub(stats.frees);
    _ = writeln!(
        ctx.out,
        "Heap size {}, {} allocated in {} object(s)",
        Bytes(stats.size as u64),
        Bytes(stats.used as u64),
        live
    );
    _ = writeln!(
        ctx.out,
        "{} allocation(s) and {} free(s) since boot\n",
        Count(stats.allocations),
        Count(stats.frees)
    );

    ctx.out.write_colored(
        theme::INFO,
        format_args!(
            "{:>8}{:>12}{:>12}{:>12}\n",
            "CLASS", "ALLOCATED", "FREE", "BYTES"
        ),
    );
    for class in heap::class_statistics() {
        let size = class.class.size();
        _ = writeln!(
            ctx.out,
            "{:>8}{:>12}{:>12}{:>12}",
            Bytes(size as u64),
            class.allocated,
            class.free,
            Bytes((class.allocated * size) as u64)
        );
    }
    let (count, bytes) = heap::large_statistics();
    _ = writeln!(
        ctx.out,
        "{:>8}{:>12}{:>12}{:>12}",
        "large",
        count,
        "-",
        Bytes(bytes as u64)
    );
    ctx.out.write_colored(
        theme::MUTED,
        format_args!("FREE only counts the objects not cached by a CPU\n"),
    );
    Ok(())
}

/// Displays the number of free blocks of each order in the buddy allocator,
/// which shows the fragmentation of the physical memory.
pub fn buddy(ctx: &mut Context<'_>, args: &[&str]) -> Result<(), Error> {
    if !args.is_empty() {
        return Err(Error::Usage);
    }

    ctx.out.write_colored(
        theme::INFO,
        format_args!(
            "{:>6}{:>12}{:>12}{:>12}\n",
            "ORDER", "BLOCK", "FREE", "BYTES"
        ),
    );
    let mut total = 0;
    for (order, count) in buddy::free_blocks().into_iter().enumerate() {
        let block = (PAGE_SIZE << order) as u64;
        let bytes = block * count as u64;
        let color = if count == 0 {
            theme::MUTED
        } else {
            theme::TEXT
        };
        ctx.out.write_colored(
            color,
            format_args!(
                "{order:>6}{:>12}{count:>12}{:>12}\n",
                Bytes(block),
                Bytes(bytes)
            ),
        );
        total += bytes;
    }
    _ = writeln!(ctx.out, "{} free in the buddy allocator", Bytes(total));
    Ok(())
}

/// The number of bytes displayed by `peek` when no length is given.
const PEEK_DEFAULT_LENGTH: usize = 128;

/// The maximum number of bytes displayed by `peek`.
const PEEK_MAX_LENGTH: usize = 4096;

/// The number of bytes per line of `peek`.
const PEEK_BYTES_PER_LINE: usize = 16;

unsafe extern "C" {
    /// The start of the code of the kernel, defined by the linker script.
    static __text_start: u8;

    /// The end of the kernel image, defined by the linker script.
    static _end: u8;
}

/// Displays the memory at the given address in hexadecimal and in ASCII. The
/// address can be a physical address, an address in the direct map of the
/// physical memory, or an address in the image of the kernel.
pub fn peek(ctx: &mut Context<'_>, args: &[&str]) -> Result<(), Error> {
    let (address, length) = match args {
        [address] => (parse_address(address)?, PEEK_DEFAULT_LENGTH),
        [address, length] => (parse_address(address)?, parse_address(length)?),
        _ => return Err(Error::Usage),
    };
    if !(1..=PEEK_MAX_LENGTH).contains(&length) {
        return Err(Error::Failed(format!(
            "The length must be between 1 and {PEEK_MAX_LENGTH} bytes"
        )));
    }

    let start = readable_address(address, length)?;
    // SAFETY: `readable_address` checked that the whole range is mapped, in
    // RAM or in the image of the kernel. The memory may be modified by other
    // CPUs while it is read, so it is only read with volatile byte reads.
    let read = |offset: usize| unsafe { start.add(offset).read_volatile() };

    for line in (0..length).step_by(PEEK_BYTES_PER_LINE) {
        let count = PEEK_BYTES_PER_LINE.min(length - line);
        ctx.out
            .write_colored(theme::MUTED, format_args!("{:016x}  ", address + line));
        for i in 0..PEEK_BYTES_PER_LINE {
            if i < count {
                let byte = read(line + i);
                let color = if byte == 0 { theme::MUTED } else { theme::TEXT };
                ctx.out.write_colored(color, format_args!("{byte:02x} "));
            } else {
                _ = write!(ctx.out, "   ");
            }
        }
        _ = write!(ctx.out, " ");
        for i in 0..count {
            let byte = read(line + i);
            let ch = if byte.is_ascii_graphic() || byte == b' ' {
                char::from(byte)
            } else {
                '.'
            };
            ctx.out.put_char(ch);
        }
        ctx.out.finish_line();
    }
    Ok(())
}

/// Parses a number in decimal, or in hexadecimal with the `0x` prefix.
fn parse_address(text: &str) -> Result<usize, Error> {
    let text = text.replace('_', "");
    let parsed = match text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        Some(hex) => usize::from_str_radix(hex, 16),
        None => text.parse(),
    };
    parsed.map_err(|_| Error::Failed(format!("Invalid number: {text}")))
}

/// Returns a pointer to read `length` bytes at the given address, if they can
/// be read without faulting:
/// - an address in the image of the kernel (code, data, read-only data and
///   BSS) is used as is;
/// - an address in the direct map of the physical memory, or a physical
///   address (translated into the direct map), is accepted if every page of
///   the range is in RAM according to the metadata of the physical pages.
fn readable_address(address: usize, length: usize) -> Result<*const u8, Error> {
    let end = address
        .checked_add(length)
        .ok_or_else(|| Error::Failed("The range overflows the address space".into()))?;

    let image = (&raw const __text_start).addr()..(&raw const _end).addr();
    if image.contains(&address) && end <= image.end {
        return Ok(core::ptr::with_exposed_provenance(address));
    }

    // An address in the direct map is translated back into a physical address,
    // and any other address is taken as a physical address.
    let physical = Virtual::<Kernel>::try_new(address)
        .and_then(arch::page::from_hhdm)
        .map_or(address, usize::from);

    // The metadata table is indexed by frame directly, since an address out of
    // the physical address space cannot even be turned into a `Physical`.
    let table = page::metadata().table();
    let first = physical / PAGE_SIZE;
    let last = (physical + length - 1) / PAGE_SIZE;
    for frame in first..=last {
        let readable = table
            .get(frame)
            .is_some_and(|page| !matches!(*page.lock(), Page::Reserved | Page::Poisoned));
        if !readable {
            return Err(Error::Failed(format!(
                "{:#x} is neither in RAM nor in the kernel image ({:#x}-{:#x})",
                frame * PAGE_SIZE,
                image.start,
                image.end
            )));
        }
    }

    let virt = arch::page::translate(Physical::new(physical))
        .ok_or_else(|| Error::Failed("The address is not in the direct map".into()))?;
    Ok(virt.as_ptr())
}
