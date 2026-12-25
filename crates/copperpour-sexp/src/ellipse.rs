//! KiCad 11's elliptical graphics: `gr_ellipse`, `gr_ellipse_arc` and their
//! `fp_` forms (`SHAPE_ELLIPSE`, `libs/kimath/src/geometry/shape_ellipse.cpp`).

use crate::parser::SexpNode;
use std::f64::consts::{PI, TAU};

type Point = (f64, f64);

/// An ellipse or an arc of one: the points `centre + cos(t)·major +
/// sin(t)·minor` as `t` runs from `start` through `sweep` radians. KiCad's arc
/// angles are this `t`, not the direction from the centre.
///
/// Holding the half axes as vectors lets any footprint placement act on them.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Ellipse {
    centre: Point,
    major: Point,
    minor: Point,
    start: f64,
    sweep: f64,
}

impl Ellipse {
    /// Read a `…_ellipse` or `…_ellipse_arc` node; `None` when a value is
    /// missing or not finite, or a radius is not positive.
    pub fn read(node: &SexpNode) -> Option<Self> {
        let number = |tag: &str| node.find_f64(tag).filter(|value| value.is_finite());
        let radius = |tag: &str| number(tag).filter(|value| *value > 0.0);
        let (a, b) = (radius("major_radius")?, radius("minor_radius")?);
        let (sin, cos) = number("rotation_angle")?.to_radians().sin_cos();
        let (start, sweep) = if node.head()?.ends_with("_ellipse_arc") {
            let (start, end) = (number("start_angle")?, number("end_angle")?);
            // `SHAPE_ELLIPSE::sweepRange`: a full turn at most, always forward.
            let sweep = match end - start {
                turn if turn.abs() >= 360.0 => 360.0,
                back if back < 0.0 => back + 360.0,
                sweep => sweep,
            };
            (start.to_radians(), sweep.to_radians())
        } else {
            (0.0, TAU)
        };
        Some(Self {
            centre: node.find("center")?.finite_pair()?,
            major: (a * cos, a * sin),
            minor: (-b * sin, b * cos),
            start,
            sweep,
        })
    }

    /// The ellipse where `place`, a footprint's rigid move, puts it.
    pub fn placed(self, place: impl Fn(Point) -> Point) -> Self {
        let centre = place(self.centre);
        let axis = |(dx, dy): Point| {
            let (x, y) = place((self.centre.0 + dx, self.centre.1 + dy));
            (x - centre.0, y - centre.1)
        };
        Self {
            centre,
            major: axis(self.major),
            minor: axis(self.minor),
            ..self
        }
    }

    /// The same curve run from its end to its start.
    pub fn reversed(self) -> Self {
        Self {
            start: self.start + self.sweep,
            sweep: -self.sweep,
            ..self
        }
    }

    fn at(&self, t: f64) -> Point {
        let (sin, cos) = t.sin_cos();
        (
            self.centre.0 + cos * self.major.0 + sin * self.minor.0,
            self.centre.1 + cos * self.major.1 + sin * self.minor.1,
        )
    }

    /// The first and last points; the same point for a whole ellipse.
    pub fn ends(&self) -> (Point, Point) {
        (self.at(self.start), self.at(self.start + self.sweep))
    }

    /// The exact `(min_x, min_y, max_x, max_y)`, without any stroke.
    pub fn bbox(&self) -> (f64, f64, f64, f64) {
        let (first, last) = self.ends();
        let on_curve = |t: f64| {
            let ahead = (t - self.start) * self.sweep.signum();
            ahead.rem_euclid(TAU) <= self.sweep.abs()
        };
        // Where dx/dt or dy/dt is 0.
        let x_extreme = self.minor.0.atan2(self.major.0);
        let y_extreme = self.minor.1.atan2(self.major.1);
        [x_extreme, x_extreme + PI, y_extreme, y_extreme + PI]
            .into_iter()
            .filter(|t| on_curve(*t))
            .map(|t| self.at(t))
            .chain([last])
            .fold(
                (first.0, first.1, first.0, first.1),
                |(x0, y0, x1, y1), (x, y)| (x0.min(x), y0.min(y), x1.max(x), y1.max(y)),
            )
    }

    /// The curve as points on it, both ends included, and how far its chords
    /// lie from it at most: within `tolerance` unless that needs more than
    /// `max_chords`.
    pub fn chords(&self, tolerance: f64, max_chords: usize) -> (Vec<Point>, f64) {
        // A step of θ strays from a unit circle by 1 − cos(θ/2), which the
        // half axes stretch by the longer one at most.
        let longest = self
            .major
            .0
            .hypot(self.major.1)
            .max(self.minor.0.hypot(self.minor.1));
        // A quarter turn at most keeps a coarse chain from collapsing.
        let step = (2.0 * (1.0 - (tolerance / longest).min(1.0)).acos()).min(PI / 2.0);
        // A step of 0 gives infinity, which the cap takes.
        let chords = (self.sweep.abs() / step)
            .ceil()
            .max(1.0)
            .min(max_chords as f64);
        let points = (0..=chords as usize)
            .map(|k| self.at(self.start + self.sweep * k as f64 / chords))
            .collect();
        let sag = longest * (1.0 - (self.sweep / chords / 2.0).cos());
        (points, sag)
    }
}
