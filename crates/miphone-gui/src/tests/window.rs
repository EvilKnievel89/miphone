//! The icon of the program.

use crate::window::{bitmap_in_ico, largest_png_in_ico, window_icon, ICO};

#[test]
fn title_bar_icon_has_its_frame_on_all_sides() {
    for (wanted, width) in [(16, 16), (20, 20), (25, 24), (30, 32), (40, 40), (59, 64)] {
        let image = bitmap_in_ico(ICO, wanted).expect("bitmap");
        assert_eq!(image.size, [width, width], "{wanted}");
        let (last, middle) = (image.size[0] - 1, image.size[0] / 2);
        // From 40 pixels on there is a margin around the frame, and its edge is smoothed.
        let turquoise = |at: &dyn Fn(usize) -> (usize, usize)| (0..4).any(|i| image[at(i)].g() > 150 && image[at(i)].a() > 150);
        assert!(turquoise(&|i| (i, middle)), "{wanted}: left");
        assert!(turquoise(&|i| (last - i, middle)), "{wanted}: right");
        assert!(turquoise(&|i| (middle, i)), "{wanted}: top");
        assert!(turquoise(&|i| (middle, last - i)), "{wanted}: bottom");
    }
    assert!(bitmap_in_ico(b"", 20).is_none());
    assert!(bitmap_in_ico(&ICO[..400], 20).is_none(), "truncated file");
}

#[test]
fn finds_png_in_icon_file() {
    // Directory with a 32 px bitmap entry and a 256 px PNG entry.
    let mut ico = vec![0, 0, 1, 0, 2, 0];
    let png = b"\x89PNG....";
    let bmp = [40u8, 0, 0, 0];
    let entry = |width: u8, len: usize, offset: usize| {
        let mut e = vec![width, width, 0, 0, 1, 0, 32, 0];
        e.extend((len as u32).to_le_bytes());
        e.extend((offset as u32).to_le_bytes());
        e
    };
    ico.extend(entry(32, bmp.len(), 38));
    ico.extend(entry(0, png.len(), 42));
    ico.extend(bmp);
    ico.extend(png);
    assert_eq!(largest_png_in_ico(&ico), Some(&png[..]));
    assert_eq!(largest_png_in_ico(&ico[..40]), None, "truncated file");
    assert_eq!(largest_png_in_ico(b""), None);
    // The real icon contains a PNG image that decodes.
    assert!(window_icon().width >= 64);
}
