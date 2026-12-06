//! Outlining elements on a screenshot and labeling each with its number, so what an agent sees can be
//! matched to what `list_elements` lists.

use image::{Rgb, RgbImage};

/// An element to outline: its number, and its frame in pixels as left, top, width and height.
pub struct Mark {
    pub number: u32,
    pub frame: (f64, f64, f64, f64),
}

/// Dark enough for white digits to stand out, and different enough to tell neighbors apart.
const COLORS: [[u8; 3]; 6] =
    [[214, 39, 40], [31, 119, 180], [44, 160, 44], [148, 103, 189], [255, 127, 14], [23, 128, 128]];

const LINE: i64 = 2;

/// Each digit's pixel is drawn as a square this many pixels wide.
const DOT: i64 = 3;

/// Space around the digits inside a label.
const PAD: i64 = 2;

/// The digits 0 to 9, three pixels wide and five tall, one row to a byte.
const DIGITS: [[u8; 5]; 10] = [
    [0b111, 0b101, 0b101, 0b101, 0b111],
    [0b010, 0b110, 0b010, 0b010, 0b111],
    [0b111, 0b001, 0b111, 0b100, 0b111],
    [0b111, 0b001, 0b111, 0b001, 0b111],
    [0b101, 0b101, 0b111, 0b001, 0b001],
    [0b111, 0b100, 0b111, 0b001, 0b111],
    [0b111, 0b100, 0b111, 0b101, 0b111],
    [0b111, 0b001, 0b001, 0b001, 0b001],
    [0b111, 0b101, 0b111, 0b101, 0b111],
    [0b111, 0b101, 0b111, 0b001, 0b111],
];

pub fn draw(image: &mut RgbImage, marks: &[Mark]) {
    let color = |i: usize| Rgb(COLORS[i % COLORS.len()]);
    for (i, mark) in marks.iter().enumerate() {
        let (x, y, w, h) = mark.frame;
        let (left, top) = (x.round() as i64, y.round() as i64);
        let (right, bottom) = ((x + w).round() as i64, (y + h).round() as i64);
        fill(image, (left, top), (right, top + LINE), color(i));
        fill(image, (left, bottom - LINE), (right, bottom), color(i));
        fill(image, (left, top), (left + LINE, bottom), color(i));
        fill(image, (right - LINE, top), (right, bottom), color(i));
    }
    // Labels go on top of every outline, so none is hidden by a neighbor's.
    for (i, mark) in marks.iter().enumerate() {
        let (x, y, _, _) = mark.frame;
        label(image, mark.number, (x.round() as i64, y.round() as i64), color(i));
    }
}

/// `number` in white on `color`, with its top-left corner at `at`.
fn label(image: &mut RgbImage, number: u32, at: (i64, i64), color: Rgb<u8>) {
    let digits: Vec<usize> = number.to_string().bytes().map(|b| usize::from(b - b'0')).collect();
    let glyph = (3 * DOT, 5 * DOT);
    let width = digits.len() as i64 * (glyph.0 + DOT) - DOT + 2 * PAD;
    let height = glyph.1 + 2 * PAD;
    fill(image, at, (at.0 + width, at.1 + height), color);
    for (n, &digit) in digits.iter().enumerate() {
        let left = at.0 + PAD + n as i64 * (glyph.0 + DOT);
        for (row, bits) in DIGITS[digit].iter().enumerate() {
            for column in 0..3 {
                if bits & (0b100 >> column) != 0 {
                    let corner = (left + column * DOT, at.1 + PAD + row as i64 * DOT);
                    fill(image, corner, (corner.0 + DOT, corner.1 + DOT), Rgb([255, 255, 255]));
                }
            }
        }
    }
}

/// Fills the rectangle from `from` up to but not including `to`, leaving out what's outside the image.
fn fill(image: &mut RgbImage, from: (i64, i64), to: (i64, i64), color: Rgb<u8>) {
    let clamp = |v: i64, max: u32| v.clamp(0, i64::from(max)) as u32;
    let (width, height) = image.dimensions();
    for y in clamp(from.1, height)..clamp(to.1, height) {
        for x in clamp(from.0, width)..clamp(to.0, width) {
            image.put_pixel(x, y, color);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outlines_and_labels_an_element() {
        let mut image = RgbImage::new(100, 100);
        draw(&mut image, &[Mark { number: 7, frame: (20.0, 30.0, 50.0, 40.0) }]);
        let red = Rgb(COLORS[0]);
        assert_eq!(image.get_pixel(60, 30), &red, "top edge");
        assert_eq!(image.get_pixel(69, 50), &red, "right edge");
        assert_eq!(image.get_pixel(45, 50), &Rgb([0, 0, 0]), "inside is left alone");
        assert_eq!(image.get_pixel(22, 32), &Rgb([255, 255, 255]), "the 7's top-left pixel");
    }

    #[test]
    fn leaves_out_what_falls_off_the_image() {
        let mut image = RgbImage::new(10, 10);
        draw(&mut image, &[Mark { number: 123, frame: (-20.0, 5.0, 100.0, 100.0) }]);
        assert_eq!(image.get_pixel(5, 6), &Rgb(COLORS[0]));
    }
}
