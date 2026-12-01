use serde::{Deserialize, Serialize};

/// A sum that keeps the low digits plain addition drops (Neumaier's
/// compensated summation): equal and opposite amounts cancel to exactly
/// zero, and a total of many terms is the correctly rounded sum in nearly
/// every case. Totals are summed this way: added up plainly, a group's
/// eliminations, netting to zero with the entities they eliminate, left a
/// residue of 1e-10 that counted as a value (and kept rows the reference
/// server suppresses).
#[derive(Debug, Clone, Copy, Default)]
pub struct Sum {
    sum: f64,
    compensation: f64,
}

impl Sum {
    #[inline]
    pub fn add(&mut self, x: f64) {
        let t = self.sum + x;
        // (An infinite or NaN term makes the sum what plain addition makes
        // it: the correction would be inf - inf.)
        if !t.is_finite() {
            self.sum = t;
            return;
        }
        if self.sum.abs() >= x.abs() {
            self.compensation += (self.sum - t) + x;
        } else {
            self.compensation += (x - t) + self.sum;
        }
        self.sum = t;
    }

    /// Adds another sum, the digits it kept included: parts of a total
    /// summed on several threads come together as if summed in one pass.
    /// (Their rounded values added up left a residue where the parts did
    /// not cancel one by one.)
    #[inline]
    pub fn merge(&mut self, other: Sum) {
        self.add(other.sum);
        if self.sum.is_finite() {
            self.compensation += other.compensation;
        }
    }

    /// The value of a kept sum moved forward by adding the terms that came
    /// and taking away those that went, `moved` in all, where it can be
    /// told from their rounding: exactly zero, or not tiny next to what
    /// moved. `None`: the leaves are to be summed again. (The terms a
    /// compensated sum holds cancel exactly, so what is left of a total
    /// after a large amount came and went is the sum of its cells; a
    /// residue of weighted terms rounded differently is the only thing a
    /// tiny value can be mistaken for.)
    #[inline]
    pub fn settled(self, moved: f64) -> Option<f64> {
        let v = self.value();
        (v == 0.0 || !v.is_finite() || v.abs() > moved * 1e-12).then_some(v)
    }

    /// The same sum as its value and what the value leaves out (an exact
    /// two-term form). A sum is kept this way between the times it is
    /// moved forward: after a large amount went, the digits kept would
    /// otherwise be as coarse as that amount's, and the terms added next
    /// would be rounded to them.
    #[inline]
    pub fn normalized(self) -> Sum {
        let t = self.sum + self.compensation;
        if !t.is_finite() {
            return self;
        }
        let high = t - self.sum;
        let low = t - high;
        Sum { sum: t, compensation: (self.sum - low) + (self.compensation - high) }
    }

    #[inline]
    pub fn value(self) -> f64 {
        if self.sum.is_finite() {
            self.sum + self.compensation
        } else {
            self.sum
        }
    }
}

/// A cell value: The reference server cells are either double precision numbers or strings.
/// An empty numeric cell reads as `0`, an empty string cell as `""`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum CellValue {
    Number(f64),
    String(String),
}

/// Most bytes a string cell holds (its length fits sixteen bits). Longer
/// strings are refused where cells are written.
pub const MAX_STRING_CELL_BYTES: usize = u16::MAX as usize;

impl CellValue {
    pub fn as_number(&self) -> Option<f64> {
        match self {
            CellValue::Number(n) => Some(*n),
            CellValue::String(_) => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            CellValue::String(s) => Some(s),
            CellValue::Number(_) => None,
        }
    }

    /// True for values that are not stored (0 / empty string).
    pub fn is_empty(&self) -> bool {
        match self {
            CellValue::Number(n) => *n == 0.0,
            CellValue::String(s) => s.is_empty(),
        }
    }
}

impl From<f64> for CellValue {
    fn from(n: f64) -> Self {
        CellValue::Number(n)
    }
}

impl From<&str> for CellValue {
    fn from(s: &str) -> Self {
        CellValue::String(s.to_string())
    }
}

impl From<String> for CellValue {
    fn from(s: String) -> Self {
        CellValue::String(s)
    }
}
