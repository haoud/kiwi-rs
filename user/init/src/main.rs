#![no_std]
#![no_main]

#[xstd::main]
pub fn main() {
    loop {
        xstd::task::yield_now();
    }
}
