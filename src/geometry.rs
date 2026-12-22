//! Where things are. Screen positions are in the units the OS uses for input (points on macOS, pixels elsewhere),
//! across all displays. The agent only ever sees pixels of the last image; [`View`] converts between the two.

use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

impl Point {
    pub fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }

    pub fn distance(self, other: Point) -> f64 {
        (self.x - other.x).hypot(self.y - other.y)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Rect {
    pub fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub fn contains(&self, p: Point) -> bool {
        p.x >= self.x && p.y >= self.y && p.x < self.x + self.width && p.y < self.y + self.height
    }

    pub fn intersect(&self, other: &Rect) -> Option<Rect> {
        let x = self.x.max(other.x);
        let y = self.y.max(other.y);
        let right = (self.x + self.width).min(other.x + other.width);
        let bottom = (self.y + self.height).min(other.y + other.height);
        (right > x && bottom > y).then(|| Rect::new(x, y, right - x, bottom - y))
    }
}

/// The last image the agent received: which part of the screen it shows, and its size in pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct View {
    /// Index of the display.
    pub display: usize,
    pub area: Rect,
    pub width: u32,
    pub height: u32,
}

impl View {
    /// The screen position of an image pixel (its center).
    pub fn to_screen(&self, x: f64, y: f64) -> Result<Point, String> {
        let inside = x >= 0.0 && y >= 0.0 && x < self.width as f64 && y < self.height as f64;
        if !inside {
            return Err(format!(
                "({x}, {y}) is outside the last image, which is {} x {} pixels. Use pixel positions from that image.",
                self.width, self.height
            ));
        }
        let scale_x = self.area.width / self.width as f64;
        let scale_y = self.area.height / self.height as f64;
        // The center of the last pixel can round onto the next display.
        let last_x = self.area.x + self.area.width - 1.0;
        let last_y = self.area.y + self.area.height - 1.0;
        Ok(Point::new(
            (self.area.x + (x + 0.5) * scale_x).min(last_x).floor(),
            (self.area.y + (y + 0.5) * scale_y).min(last_y).floor(),
        ))
    }

    /// The screen area of a region of the image, given as `[x, y, width, height]`.
    pub fn region(&self, region: [f64; 4]) -> Result<Rect, String> {
        let [x, y, width, height] = region;
        if x < 0.0
            || y < 0.0
            || width < 8.0
            || height < 8.0
            || x + width > self.width as f64
            || y + height > self.height as f64
        {
            return Err(format!(
                "the region [x, y, width, height] must be at least 8 x 8 and inside the last image, which is {} x {} \
                 pixels",
                self.width, self.height
            ));
        }
        let scale_x = self.area.width / self.width as f64;
        let scale_y = self.area.height / self.height as f64;
        Ok(Rect::new(
            self.area.x + x * scale_x,
            self.area.y + y * scale_y,
            width * scale_x,
            height * scale_y,
        ))
    }

    /// A screen area in image pixels, or `None` when the image doesn't show it.
    pub fn to_image(&self, area: &Rect) -> Option<[i64; 4]> {
        let seen = self.area.intersect(area)?;
        let scale_x = self.width as f64 / self.area.width;
        let scale_y = self.height as f64 / self.area.height;
        Some([
            ((seen.x - self.area.x) * scale_x).floor() as i64,
            ((seen.y - self.area.y) * scale_y).floor() as i64,
            (seen.width * scale_x).ceil() as i64,
            (seen.height * scale_y).ceil() as i64,
        ])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 1470 x 956 point Retina display shown as 1568 x 1020.
    fn retina() -> View {
        View {
            display: 0,
            area: Rect::new(0.0, 0.0, 1470.0, 956.0),
            width: 1568,
            height: 1020,
        }
    }

    #[test]
    fn maps_corners_and_center() {
        let v = retina();
        assert_eq!(v.to_screen(0.0, 0.0).unwrap(), Point::new(0.0, 0.0));
        assert_eq!(v.to_screen(784.0, 510.0).unwrap(), Point::new(735.0, 478.0));
        assert_eq!(
            v.to_screen(1567.0, 1019.0).unwrap(),
            Point::new(1469.0, 955.0)
        );
    }

    #[test]
    fn maps_a_display_left_of_the_main_one() {
        let v = View {
            display: 1,
            area: Rect::new(-1920.0, -200.0, 1920.0, 1080.0),
            width: 960,
            height: 540,
        };
        assert_eq!(v.to_screen(0.0, 0.0).unwrap(), Point::new(-1919.0, -199.0));
        assert_eq!(v.to_screen(959.0, 539.0).unwrap(), Point::new(-1.0, 879.0));
    }

    #[test]
    fn refuses_positions_outside_the_image() {
        let v = retina();
        for (x, y) in [
            (-1.0, 5.0),
            (5.0, -0.1),
            (1568.0, 5.0),
            (5.0, 1020.0),
            (f64::NAN, 1.0),
        ] {
            assert!(v.to_screen(x, y).is_err(), "{x}, {y}");
        }
    }

    #[test]
    fn a_zoomed_view_maps_back_to_the_same_place() {
        let full = retina();
        let area = full.region([400.0, 300.0, 200.0, 100.0]).unwrap();
        let zoom = View {
            display: 0,
            area,
            width: 375,
            height: 187,
        };
        let through_zoom = zoom.to_screen(187.0, 93.0).unwrap();
        let direct = full.to_screen(500.0, 350.0).unwrap();
        assert!(
            through_zoom.distance(direct) <= 1.5,
            "{through_zoom:?} {direct:?}"
        );
    }

    #[test]
    fn refuses_bad_regions() {
        let v = retina();
        assert!(v.region([0.0, 0.0, 4.0, 100.0]).is_err());
        assert!(v.region([1500.0, 0.0, 100.0, 100.0]).is_err());
        assert!(v.region([0.0, 0.0, 1568.0, 1020.0]).is_ok());
    }

    #[test]
    fn areas_come_back_in_image_pixels() {
        let v = View {
            display: 0,
            area: Rect::new(100.0, 100.0, 200.0, 200.0),
            width: 400,
            height: 400,
        };
        assert_eq!(
            v.to_image(&Rect::new(150.0, 150.0, 10.0, 10.0)),
            Some([100, 100, 20, 20])
        );
        assert_eq!(
            v.to_image(&Rect::new(0.0, 0.0, 150.0, 150.0)),
            Some([0, 0, 100, 100])
        );
        assert_eq!(v.to_image(&Rect::new(0.0, 0.0, 50.0, 50.0)), None);
    }
}
