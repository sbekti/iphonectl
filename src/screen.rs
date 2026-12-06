//! Screen geometry and screenshots.
//!
//! Everything outside the HID code works in points, the unit iOS lays out its interface in, measured from
//! the top-left corner of the screen as the person holding the phone sees it. A screenshot is scaled down
//! from pixels to points, so a spot in the image is the same spot to tap. The touchscreen doesn't turn with
//! the interface, so [`Orientation::to_upright`] maps points back to how the panel sits in the phone.

use std::io::Cursor;

use anyhow::{Context, Result};
use image::{ImageFormat, codecs::jpeg::JpegEncoder, imageops::FilterType};
use serde::Deserialize;

use crate::marks::{self, Mark};

/// A position on screen, in points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

/// A screen size, in points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Size {
    pub width: f64,
    pub height: f64,
}

impl Size {
    pub fn from_pixels(width: u32, height: u32, scale: f64) -> Self {
        Self { width: f64::from(width) / scale, height: f64::from(height) / scale }
    }

    pub fn contains(self, p: Point) -> bool {
        p.x.is_finite()
            && p.y.is_finite()
            && (0.0..=self.width).contains(&p.x)
            && (0.0..=self.height).contains(&p.y)
    }
}

/// Which way the interface is turned. The names are Apple's, which describe where the Home button would be.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Orientation {
    Portrait,
    PortraitUpsideDown,
    /// Turned a quarter counterclockwise: the top of the phone, with the camera, is on the left.
    LandscapeRight,
    /// Turned a quarter clockwise: the top of the phone is on the right.
    LandscapeLeft,
}

impl Orientation {
    /// The screen as the person sees it, given its size held upright.
    pub fn screen(self, upright: Size) -> Size {
        match self {
            Self::Portrait | Self::PortraitUpsideDown => upright,
            Self::LandscapeRight | Self::LandscapeLeft => {
                Size { width: upright.height, height: upright.width }
            }
        }
    }

    /// Where a point the person sees lies on the screen held upright.
    pub fn to_upright(self, p: Point, upright: Size) -> Point {
        let Size { width: w, height: h } = upright;
        match self {
            Self::Portrait => p,
            Self::PortraitUpsideDown => Point { x: w - p.x, y: h - p.y },
            // The person's left edge is the phone's top, and their top edge is the phone's right side.
            Self::LandscapeRight => Point { x: w - p.y, y: p.x },
            // The person's left edge is the phone's bottom, and their top edge is the phone's left side.
            Self::LandscapeLeft => Point { x: p.y, y: h - p.x },
        }
    }
}

/// How a screenshot is encoded. JPEG is about a twentieth of the size and fine for reading a screen; PNG is
/// exact.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Format {
    #[default]
    Jpeg,
    Png,
}

impl Format {
    pub fn mime_type(self) -> &'static str {
        match self {
            Self::Jpeg => "image/jpeg",
            Self::Png => "image/png",
        }
    }
}

/// JPEG quality that keeps small text readable.
const JPEG_QUALITY: u8 = 80;

/// A rectangle on screen, in points from the top-left corner as the screen is turned.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize, schemars::JsonSchema)]
pub struct Region {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// Scales a screenshot from pixels to points, outlines `marks` on it, crops it to `region` if one is given,
/// and encodes it as `format`. The part of a region that's off screen is left out.
pub fn to_points(
    shot: &[u8],
    scale: f64,
    region: Option<Region>,
    format: Format,
    marks: &[Mark],
) -> Result<Vec<u8>> {
    let image = image::load_from_memory(shot)
        .context("the phone sent a screenshot that couldn't be read")?;
    let size = Size::from_pixels(image.width(), image.height(), scale);
    // The screen has no transparency to keep.
    let mut image = image
        .resize_exact(size.width.round() as u32, size.height.round() as u32, FilterType::Triangle)
        .to_rgb8();
    marks::draw(&mut image, marks);
    if let Some(r) = region {
        let (screen_width, screen_height) = (f64::from(image.width()), f64::from(image.height()));
        let (left, top) = (r.x.max(0.0), r.y.max(0.0));
        let (right, bottom) =
            ((r.x + r.width).min(screen_width), (r.y + r.height).min(screen_height));
        if right - left < 1.0 || bottom - top < 1.0 {
            return Err(crate::phone::Invalid(format!(
                "the region is off the screen, which is {screen_width} x {screen_height} points"
            ))
            .into());
        }
        let (x, y) = (left.round() as u32, top.round() as u32);
        let (width, height) = ((right - left).round() as u32, (bottom - top).round() as u32);
        image = image::imageops::crop_imm(&image, x, y, width, height).to_image();
    }
    let mut out = Cursor::new(Vec::new());
    match format {
        Format::Jpeg => {
            image.write_with_encoder(JpegEncoder::new_with_quality(&mut out, JPEG_QUALITY))
        }
        Format::Png => image.write_to(&mut out, ImageFormat::Png),
    }
    .context("couldn't encode the screenshot")?;
    Ok(out.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    const UPRIGHT: Size = Size { width: 400.0, height: 800.0 };

    #[test]
    fn converts_pixels_to_points() {
        assert_eq!(Size::from_pixels(1179, 2556, 3.0), Size { width: 393.0, height: 852.0 });
    }

    #[test]
    fn knows_what_is_on_screen() {
        let screen = Size { width: 393.0, height: 852.0 };
        assert!(screen.contains(Point { x: 0.0, y: 0.0 }));
        assert!(screen.contains(Point { x: 393.0, y: 852.0 }));
        assert!(!screen.contains(Point { x: -0.5, y: 10.0 }));
        assert!(!screen.contains(Point { x: 10.0, y: f64::NAN }));
    }

    #[test]
    fn landscape_screens_are_wide() {
        assert_eq!(
            Orientation::LandscapeLeft.screen(UPRIGHT),
            Size { width: 800.0, height: 400.0 }
        );
        assert_eq!(Orientation::PortraitUpsideDown.screen(UPRIGHT), UPRIGHT);
    }

    #[test]
    fn maps_the_corner_the_person_sees_as_top_left() {
        let top_left = Point { x: 0.0, y: 0.0 };
        let upright = |o: Orientation| o.to_upright(top_left, UPRIGHT);
        assert_eq!(upright(Orientation::Portrait), Point { x: 0.0, y: 0.0 });
        assert_eq!(upright(Orientation::PortraitUpsideDown), Point { x: 400.0, y: 800.0 });
        // Top of the phone on the left: the person's top-left is the phone's top-right.
        assert_eq!(upright(Orientation::LandscapeRight), Point { x: 400.0, y: 0.0 });
        // Top of the phone on the right: the person's top-left is the phone's bottom-left.
        assert_eq!(upright(Orientation::LandscapeLeft), Point { x: 0.0, y: 800.0 });
    }

    #[test]
    fn scales_screenshots_to_points() {
        let mut png = Cursor::new(Vec::new());
        image::RgbImage::new(60, 30)
            .write_to(&mut png, ImageFormat::Png)
            .expect("encoding a blank image");
        let out = to_points(png.get_ref(), 3.0, None, Format::Png, &[]).expect("scaling");
        let scaled = image::load_from_memory(&out).expect("decoding the result");
        assert_eq!((scaled.width(), scaled.height()), (20, 10));
    }

    #[test]
    fn crops_to_a_region_in_points_and_keeps_it_on_screen() {
        let mut png = Cursor::new(Vec::new());
        image::RgbImage::new(60, 30)
            .write_to(&mut png, ImageFormat::Png)
            .expect("encoding a blank image");
        let crop = |x, y, width, height| {
            let region = Region { x, y, width, height };
            to_points(png.get_ref(), 3.0, Some(region), Format::Jpeg, &[])
                .map(|out| image::load_from_memory(&out).expect("decoding the result"))
                .map(|image| (image.width(), image.height()))
        };
        assert_eq!(crop(5.0, 2.0, 10.0, 4.0).expect("a region on screen"), (10, 4));
        assert_eq!(crop(15.0, 5.0, 10.0, 10.0).expect("a region partly off screen"), (5, 5));
        assert!(crop(30.0, 0.0, 5.0, 5.0).is_err(), "a region off screen");
        assert_eq!(
            crop(-5.0, 0.0, 10.0, 4.0).expect("a region starting left of the screen"),
            (5, 4)
        );
    }
}
