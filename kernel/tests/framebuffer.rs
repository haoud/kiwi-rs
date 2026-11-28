//! Drawing on the real framebuffer set up by the bootloader.
//!
//! The pixels are read back through the address given by the bootloader. The
//! expected values come from the pixel format reported by the bootloader: each
//! 8-bit color component is reduced to its `size` most significant bits and
//! placed at its `shift`. The drawing functions are documented to clip what
//! they draw to the bounds of the framebuffer, whatever the coordinates.
#![no_std]
#![no_main]
#![feature(custom_test_frameworks)]
#![test_runner(kernel::test::runner)]
#![reexport_test_harness_main = "test_main"]
// The tests panic when they fail: there is nothing to document.
#![allow(clippy::missing_panics_doc)]

use kernel::{
    arch::framebuffer::{FramebufferInfo, PixelFormat, framebuffer},
    library::lock::spin::Spinlock,
    video::{Font, Framebuffer, Rgb, framebuffer::Error},
};

kernel::test_harness!();

/// The framebuffer, taken by the first test that needs it.
static FRAMEBUFFER: Spinlock<Option<Framebuffer>> = Spinlock::new(None);

const BLACK: Rgb = Rgb::new(0, 0, 0);
const RED: Rgb = Rgb::new(0xFF, 0x10, 0x01);
const BLUE: Rgb = Rgb::new(0x02, 0x40, 0xFE);

fn info() -> FramebufferInfo {
    framebuffer().expect("The bootloader did not provide a framebuffer")
}

/// Runs a closure with the framebuffer, taking it if needed.
fn with_framebuffer<R>(f: impl FnOnce(&mut Framebuffer) -> R) -> R {
    let mut framebuffer = FRAMEBUFFER.lock();
    if framebuffer.is_none() {
        *framebuffer = Some(Framebuffer::take().expect("Cannot take the framebuffer"));
    }
    f(framebuffer.as_mut().unwrap())
}

/// Reads a pixel directly in the memory of the framebuffer.
fn pixel(x: usize, y: usize) -> u32 {
    let info = info();
    assert!(x < info.width && y < info.height);
    let address = info.address.as_usize() + y * info.pitch + x * 4;
    // SAFETY: The pixel is inside the framebuffer, mapped by the bootloader.
    unsafe { (address as *const u32).read_volatile() }
}

/// Encodes a color according to the specification of the pixel format.
fn expected(format: PixelFormat, color: Rgb) -> u32 {
    let component = |value: u8, shift: u8, size: u8| {
        let mask = (1u32 << size) - 1;
        ((u32::from(value) >> (8 - size)) & mask) << shift
    };
    component(color.red, format.red_shift, format.red_size)
        | component(color.green, format.green_shift, format.green_size)
        | component(color.blue, format.blue_shift, format.blue_size)
}

#[test_case]
fn framebuffer_can_only_be_taken_once() {
    let (width, height) = with_framebuffer(|fb| (fb.width(), fb.height()));
    assert_eq!((width, height), (info().width, info().height));
    assert!(matches!(Framebuffer::take(), Err(Error::AlreadyTaken)));
}

#[test_case]
fn colors_are_encoded_with_the_pixel_format() {
    let format = info().format;
    with_framebuffer(|fb| {
        for color in [BLACK, RED, BLUE, Rgb::WHITE, Rgb::new(0x12, 0x34, 0x56)] {
            assert_eq!(
                fb.encode(color),
                expected(format, color),
                "Bad encoding of {color:?}"
            );
        }
    });
}

#[test_case]
fn clear_fills_every_visible_pixel() {
    let info = info();
    with_framebuffer(|fb| fb.clear(RED));
    let red = expected(info.format, RED);
    for y in 0..info.height {
        for x in 0..info.width {
            assert_eq!(pixel(x, y), red, "Pixel ({x}, {y}) not cleared");
        }
    }
}

#[test_case]
fn put_pixel_ignores_pixels_outside_of_the_screen() {
    let info = info();
    with_framebuffer(|fb| {
        fb.clear(BLACK);
        fb.put_pixel(3, 4, BLUE);
        fb.put_pixel(info.width, 0, RED);
        fb.put_pixel(0, info.height, RED);
        fb.put_pixel(usize::MAX, usize::MAX, RED);
    });
    let black = expected(info.format, BLACK);
    assert_eq!(pixel(3, 4), expected(info.format, BLUE));
    // A pixel just after the end of a line must not wrap to the next line.
    assert_eq!(pixel(0, 1), black);
    assert_eq!(pixel(info.width - 1, 0), black);
    assert_eq!(pixel(0, info.height - 1), black);
}

#[test_case]
fn fill_rect_is_clipped_to_the_screen() {
    let info = info();
    let (w, h) = (info.width, info.height);
    with_framebuffer(|fb| {
        fb.clear(BLACK);
        fb.fill_rect(w - 2, h - 2, 100, 100, BLUE);
        fb.fill_rect(usize::MAX - 1, 0, 10, 10, RED);
        fb.fill_rect(0, usize::MAX - 1, 10, 10, RED);
    });
    let (black, blue) = (expected(info.format, BLACK), expected(info.format, BLUE));
    for (x, y) in [
        (w - 2, h - 2),
        (w - 1, h - 2),
        (w - 2, h - 1),
        (w - 1, h - 1),
    ] {
        assert_eq!(pixel(x, y), blue);
    }
    assert_eq!(pixel(w - 3, h - 1), black);
    assert_eq!(pixel(w - 1, h - 3), black);
    // The rectangle must not wrap to the beginning of the next lines.
    assert_eq!(pixel(0, h - 1), black);
    for x in 0..10 {
        assert_eq!(pixel(x, 0), black);
    }
}

#[test_case]
fn draw_rect_draws_an_outline() {
    let info = info();
    with_framebuffer(|fb| {
        fb.clear(BLACK);
        fb.draw_rect(10, 20, 5, 4, BLUE);
    });
    let blue = expected(info.format, BLUE);
    for x in 9..16 {
        for y in 19..25 {
            let border = (10..15).contains(&x)
                && (20..24).contains(&y)
                && (x == 10 || x == 14 || y == 20 || y == 23);
            let expected = if border {
                blue
            } else {
                expected(info.format, BLACK)
            };
            assert_eq!(pixel(x, y), expected, "Bad pixel ({x}, {y})");
        }
    }
}

#[test_case]
fn draw_rect_outside_of_the_screen_draws_nothing() {
    let info = info();
    with_framebuffer(|fb| {
        fb.clear(BLACK);
        fb.draw_rect(usize::MAX - 1, 0, 4, 4, RED);
        fb.draw_rect(0, usize::MAX - 1, 4, 4, RED);
    });
    let black = expected(info.format, BLACK);
    for y in 0..8 {
        for x in 0..8 {
            assert_eq!(
                pixel(x, y),
                black,
                "Pixel ({x}, {y}) drawn by an invisible rectangle"
            );
        }
    }
}

#[test_case]
fn draw_text_draws_the_glyphs_of_the_font() {
    let info = info();
    let font = Font::regular();
    let end = with_framebuffer(|fb| {
        fb.clear(BLACK);
        fb.draw_text(0, 0, "Ab", &font, BLUE, RED)
    });
    assert_eq!(end, 2 * font.width());

    let (blue, red) = (expected(info.format, BLUE), expected(info.format, RED));
    for (index, ch) in "Ab".chars().enumerate() {
        let glyph = font
            .glyph(ch)
            .expect("The font has no glyph for an ASCII letter");
        for y in 0..font.height() {
            for x in 0..font.width() {
                let expected = if glyph.is_set(x, y) { blue } else { red };
                assert_eq!(pixel(index * font.width() + x, y), expected);
            }
        }
    }
}
