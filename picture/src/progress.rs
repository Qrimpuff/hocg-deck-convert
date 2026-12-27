//! How far the reading of a picture is, for a progress bar.
//!
//! How much there is to do is only known little by little (e.g. a photo can be read again turned
//! sideways), so each part of the work takes its share of what is left of the bar: it never goes
//! back, and goes faster or slower when there is less or more to do than expected.

/// A part of the work, in about seconds for a photo (the same for all that matter: only how much
/// longer some are than the others).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Work {
    /// a different one for each part
    pub part: u32,
    /// how much of it is done, from 0 to 1
    pub done: f32,
    /// how long it is
    pub length: f32,
    /// how long what comes next is, as far as is known
    pub next: f32,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Progress {
    part: Option<u32>,
    /// where the bar was at the start of the part
    from: f32,
    shown: f32,
}

impl Progress {
    /// Where the bar is now, from 0 to 1.
    pub(crate) fn at(&mut self, work: Work) -> f32 {
        if self.part != Some(work.part) {
            self.part = Some(work.part);
            self.from = self.shown;
        }
        let share = work.length / (work.length + work.next).max(f32::EPSILON);
        let now = self.from + (1.0 - self.from) * share * work.done.clamp(0.0, 1.0);
        self.shown = self.shown.max(now);
        self.shown
    }

    pub(crate) fn shown(&self) -> f32 {
        self.shown
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bar_never_goes_back() {
        let work = |part, done, next| Work {
            part,
            done,
            length: 1.0,
            next,
        };
        let mut progress = Progress::default();
        assert_eq!(progress.at(work(0, 0.0, 1.0)), 0.0);
        assert_eq!(progress.at(work(0, 1.0, 1.0)), 0.5);
        // more to do than expected
        assert_eq!(progress.at(work(1, 0.0, 3.0)), 0.5);
        assert_eq!(progress.at(work(1, 1.0, 3.0)), 0.625);
        assert_eq!(progress.at(work(1, 0.5, 3.0)), 0.625);
        // the last part ends at the end
        assert_eq!(progress.at(work(2, 0.5, 0.0)), 0.8125);
        assert_eq!(progress.at(work(2, 1.0, 0.0)), 1.0);
    }
}
