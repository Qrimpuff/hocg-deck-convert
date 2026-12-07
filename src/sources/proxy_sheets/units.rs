//! Lengths on the page, as printpdf had them (same conversions, rounding and comparisons), so
//! the sheets keep their layout without the whole PDF library in the bundle.

use std::cmp::Ordering;
use std::num::FpCategory;
use std::ops::{Add, Div, Mul, Sub, SubAssign};

use serde::{Deserialize, Serialize};

/// Millimeters
#[derive(Debug, Default, Copy, Clone, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Mm(pub f32);

/// Points: 1/72 inch, the unit of the PDF itself
#[derive(Debug, Default, Copy, Clone)]
pub struct Pt(pub f32);

/// Pixels, at a given DPI
#[derive(Debug, Default, Copy, Clone)]
pub struct Px(pub usize);

impl Mm {
    pub fn into_pt(self) -> Pt {
        self.into()
    }
}

impl From<Mm> for Pt {
    fn from(value: Mm) -> Pt {
        Pt(value.0 * 2.834_646_f32)
    }
}

impl Pt {
    /// Rounded to the nearest whole pixel
    pub fn into_px(self, dpi: f32) -> Px {
        let mm = self.0 / 2.834646_f32;
        Px((mm * (dpi / 25.4_f32)).round() as usize)
    }
}

impl Px {
    pub fn into_pt(self, dpi: f32) -> Pt {
        Mm(self.0 as f32 * (25.4 / dpi)).into()
    }
}

impl From<Pt> for lopdf::Object {
    fn from(value: Pt) -> Self {
        Self::Real(value.0)
    }
}

impl PartialEq for Mm {
    /// Equal to the thousandth, for floating point inaccuracy
    fn eq(&self, other: &Mm) -> bool {
        let comparable = |n: f32| matches!(n.classify(), FpCategory::Zero | FpCategory::Normal);
        comparable(self.0)
            && comparable(other.0)
            && (self.0 * 1000.0).round() == (other.0 * 1000.0).round()
    }
}

impl Eq for Mm {}

impl Ord for Mm {
    fn cmp(&self, other: &Mm) -> Ordering {
        if self.0 < other.0 {
            Ordering::Less
        } else if self.0 > other.0 {
            Ordering::Greater
        } else {
            Ordering::Equal
        }
    }
}

impl PartialOrd for Mm {
    fn partial_cmp(&self, other: &Mm) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Add for Mm {
    type Output = Mm;
    fn add(self, other: Mm) -> Mm {
        Mm(self.0 + other.0)
    }
}

impl Sub for Mm {
    type Output = Mm;
    fn sub(self, other: Mm) -> Mm {
        Mm(self.0 - other.0)
    }
}

impl SubAssign for Mm {
    fn sub_assign(&mut self, other: Mm) {
        self.0 -= other.0;
    }
}

impl Mul<f32> for Mm {
    type Output = Mm;
    fn mul(self, other: f32) -> Mm {
        Mm(self.0 * other)
    }
}

/// How many times one length fits in the other
impl Div for Mm {
    type Output = f32;
    fn div(self, other: Mm) -> f32 {
        self.0 / other.0
    }
}

impl Div<f32> for Mm {
    type Output = Mm;
    fn div(self, other: f32) -> Mm {
        Mm(self.0 / other)
    }
}
