//! The commands of the console that inspect the state of the kernel: its
//! interrupts and its memory allocators.

// All the handlers must have the signature of `command::Handler`, even those
// that never fail.
#![allow(clippy::unnecessary_wraps)]
use alloc::{format, string::String};
use core::fmt::Write;

use console::{
    command::{Context, Error},
    format::{Bytes, Count, Nanos},
    theme,
};

use crate::{
    arch::{
        self,
        addr::PAGE_SIZE,
        irq::stats::{self, Source},
    },
    mm::{buddy, heap},
};

/// Displays the number of interrupts received from each source since the
/// boot, with the average and longest durations of their handlers. The system
/// interrupts are counted by each CPU, and the lines for all the CPUs together
/// (their CPU is displayed as `-`). A line is named by its handler, and a
/// system interrupt has no line (displayed as `-`).
pub fn irq(ctx: &mut Context<'_>, args: &[&str]) -> Result<(), Error> {
    if !args.is_empty() {
        return Err(Error::Usage);
    }

    ctx.out.write_colored(
        theme::INFO,
        format_args!(
            "{:<5}{:<26}{:>6}{:>12}{:>12}{:>12}\n",
            "CPU", "SOURCE", "LINE", "COUNT", "AVERAGE", "LONGEST"
        ),
    );
    let mut total = 0;
    for irq in stats::snapshot() {
        let average = irq.total_ns.checked_div(irq.count).unwrap_or(0);
        let cpu = irq
            .cpu
            .map_or_else(|| String::from("-"), |cpu| format!("{cpu}"));
        let (source, line) = match irq.source {
            Source::System(system) => (system.name(), String::from("-")),
            Source::Line(line) => {
                let name = if irq.name.is_empty() {
                    "-"
                } else {
                    irq.name.as_str()
                };
                (name, format!("{}", line.number()))
            }
        };
        _ = writeln!(
            ctx.out,
            "{cpu:<5}{source:<26}{line:>6}{:>12}{:>12}{:>12}",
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
