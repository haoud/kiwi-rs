use crate::{
    arch::x86_64::io::{InlinePort, Poll, PollResult, Port, ReadWrite, Timeout, Write},
    library::lock::spin::{Spinlock, SpinlockGuard},
};

/// The internal frequency of the PIT, in Hz. This is the frequency of the
/// internal oscillator that drives the PIT, and is used to calculate the
/// number of ticks per second for a given divisor.
pub const INTERNAL_FREQ: usize = 1_193_180;

/// The number of nanoseconds between each PIT internal tick.
pub const PIT_TICK_NS: usize = 1_000_000_000 / INTERNAL_FREQ;

/// The bit of the system control port B that drives the gate of the channel 2:
/// the channel only counts while it is set.
const CHANNEL2_GATE: u8 = 1 << 0;

/// The bit of the system control port B that sends the output of the channel 2
/// to the PC speaker.
const SPEAKER_DATA: u8 = 1 << 1;

/// The bit of the system control port B that reads the output of the channel 2,
/// set once its countdown is over.
const CHANNEL2_OUTPUT: u8 = 1 << 5;

/// The number of reads of the output of the channel 2 after which a sleep is
/// considered to never end. A read takes far more than 5 ns, so this is much
/// longer than the longest sleep (50 ms).
const SLEEP_TIMEOUT: Timeout = Timeout::Iter(10_000_000);

/// Channel available for the PIT.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Channel {
    Ch0 = 0,
    Ch1 = 1,
    Ch2 = 2,
}

/// Access mode for the PIT command port.
///
/// The access mode determines how the PIT will read or write the counter value
/// for the specified channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Access {
    /// Access the counter latch.
    Latch = 0b00 << 4,

    /// Access the low byte only.
    Lobyte = 0b01 << 4,

    /// Access the high byte only.
    Hibyte = 0b10 << 4,

    /// Access the low byte first, then the high byte after.
    LoHibyte = 0b11 << 4,
}

/// Operating mode for the PIT command port. Only the one-shot mode is used
/// in this implementation, and other modes are not supported.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum OperatingMode {
    None = 0b000 << 1,
    OneShot = 0b001 << 1,
}

/// A token that represents the lock on the sleep functionality. This token is
/// used to ensure that only one thread can perform a sleep operation at a time
/// because the PIT is a shared resource and can only be configured for one
/// sleep operation at a time.
#[allow(unused)]
pub struct SleepToken<'a>(SpinlockGuard<'a, ()>);

/// A spinlock to protect the sleep functionality. This lock is used to ensure
/// that only one core can perform a sleep operation at a time because the PIT
/// is a shared resource and can only be configured for one sleep operation at
/// a time.
static SLEEP_LOCK: Spinlock<()> = Spinlock::new(());

static SCP_B: InlinePort<0x61, u8, ReadWrite> = InlinePort::new();
static CMD: InlinePort<0x43, u8, Write> = InlinePort::new();

static CHANNEL0: Port<u8, ReadWrite> = Port::new(0x40);
static CHANNEL1: Port<u8, ReadWrite> = Port::new(0x41);
static CHANNEL2: Port<u8, ReadWrite> = Port::new(0x42);

/// Configure the channel 2 of the PIT to sleep for the specified number of
/// milliseconds. The sleep starts immediately after this function is called,
/// and the `perform_sleep` function only waits for the sleep to complete.
///
/// If the PIT is already configured for a sleep operation, this function will
/// block until the previous sleep operation is completed or until the sleep
/// token returned by the previous call to this function is dropped.
///
/// This function should not be called if the PC speaker is in use: it
/// reprograms the channel 2 of the PIT, which the speaker uses, disconnects the
/// speaker and leaves the gate of the channel open.
///
/// # Panics
/// Panics if `ms` is not in the range (0, 50).
#[allow(clippy::cast_possible_truncation)]
pub fn prepare_sleep(ms: usize) -> SleepToken<'static> {
    assert!(ms <= 50, "ms must be less than or equal to 50");
    assert!(ms > 0, "ms must be greater than 0");
    let token = SleepToken(SLEEP_LOCK.lock());
    let counter = (ms * 1_000_000) / PIT_TICK_NS;

    // Disconnect the speaker, and close the gate so that the countdown does not
    // start before the whole counter is written.
    // SAFETY: This only modifies the bits of the speaker and of the gate of the
    // channel 2, which has no effect on memory safety.
    unsafe {
        SCP_B.clear_bits(CHANNEL2_GATE | SPEAKER_DATA);
    }

    write_command(Channel::Ch2, Access::LoHibyte, OperatingMode::None);
    write_channel(Channel::Ch2, counter as u16);

    // Open the gate to start the countdown, leaving the speaker disconnected.
    // SAFETY: This only modifies the bit of the gate of the channel 2, which
    // has no effect on memory safety.
    unsafe {
        SCP_B.set_bits(CHANNEL2_GATE);
    }

    token
}

/// Perform a sleep after the PIT has been configured with [`prepare_sleep`]
/// using the token returned by that function. This function will block until
/// the sleep operation is completed.
///
/// This function may return immediately if the channel 2 of the PIT has
/// already reached 0 before the function is called, which can happen if this
/// function is called after the specified duration in [`prepare_sleep`] has
/// already elapsed. See the documentation of [`prepare_sleep`] for more
/// details.
///
/// # Panics
/// Panics if the channel 2 does not reach 0 long after the duration of the
/// sleep, which means that the PIT does not work: the timers cannot be
/// calibrated without it.
pub fn perform_sleep(token: SleepToken<'static>) {
    // Wait for the channel 2 of the PIT to reach 0, which indicates that the
    // sleep operation is complete.
    // SAFETY: Polling this status bit is side-effect free for our use case.
    let result = unsafe { SCP_B.poll_until(CHANNEL2_OUTPUT, Poll::Set, SLEEP_TIMEOUT) };
    assert_eq!(
        result,
        PollResult::Success,
        "The channel 2 of the PIT never reached 0"
    );

    // Drop the sleep token to allow other threads to perform sleep operations
    // and release the lock on the sleep functionality.
    core::mem::drop(token);
}

/// Read the current value of the counter for the specified PIT channel.
///
/// This function sends a latch command to the PIT to capture the current
/// counter, and then reads the low byte and high byte from the channel's
/// port to construct the full 16-bit counter value. Using a latch command
/// allows to read the counter value properly without worrying about the
/// counter changing between reading the low byte and the high byte.
///
/// This function relies on reading and writing to I/O ports and should be used
/// with caution since I/O port operations are slow on `x86_64`.
#[must_use]
pub fn read_counter(channel: Channel) -> u16 {
    write_command(channel, Access::Latch, OperatingMode::None);

    // SAFETY: Reading from a PIT channel port should be safe and should not
    // cause any side effects that could lead to undefined behavior or memory
    // unsafety.
    unsafe {
        let port = get_channel_port(channel);
        let lo = port.read();
        let hi = port.read();
        (u16::from(hi) << 8) | u16::from(lo)
    }
}

/// Get the port associated with the specified PIT channel.
#[must_use]
fn get_channel_port(channel: Channel) -> &'static Port<u8, ReadWrite> {
    match channel {
        Channel::Ch0 => &CHANNEL0,
        Channel::Ch1 => &CHANNEL1,
        Channel::Ch2 => &CHANNEL2,
    }
}

/// Write a command to the PIT command port to configure the specified channel
/// with the given access mode and operating mode.
fn write_command(channel: Channel, access: Access, mode: OperatingMode) {
    let command = ((channel as u8) << 6) | access as u8 | mode as u8;
    // SAFETY: Writing to the command port should be safe and should not
    // cause any side effects that could lead to undefined behavior or
    // memory unsafety.
    unsafe {
        CMD.write_and_pause(command);
    }
}

/// Write a 16-bit value to the specified PIT channel.
///
/// The value is split into two 8-bit parts and written to the channel's port,
/// therefore this function assumes that the access mode for the channel has
/// been set to `LoHibyte`.
fn write_channel(channel: Channel, value: u16) {
    let port = get_channel_port(channel);

    // SAFETY: Writing to a PIT channel port should be safe and should not
    // cause any side effects that could lead to undefined behavior or memory
    // unsafety.
    unsafe {
        port.write_and_pause((value & 0xFF) as u8);
        port.write_and_pause((value >> 8) as u8);
    }
}

#[cfg(test)]
mod tests {
    use super::{SCP_B, perform_sleep, prepare_sleep};
    use crate::test::ktest;

    #[ktest]
    fn a_sleep_opens_the_channel_2_gate_with_the_speaker_off() {
        let token = prepare_sleep(1);
        // SAFETY: Reading the system control port B has no side effect.
        let state = unsafe { SCP_B.read() };
        // Bit 0 is the gate of the channel 2, bit 1 the data of the speaker.
        assert_eq!(state & 0b11, 0b01);
        perform_sleep(token);
    }
}
