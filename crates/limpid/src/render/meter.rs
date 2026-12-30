//! Liquid's resource limits: one meter, shared by every frame of a render.

use crate::error::{Error, memory_limits};

/// The limits of a render, each off when `None`. They are Ruby Liquid's, counted as it counts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Limits {
    /// Nodes rendered and loop items walked in one template.
    pub render_score: Option<u64>,
    /// The same, summed over the template and its partials.
    pub cumulative_render_score: Option<u64>,
    /// Bytes of output.
    pub render_length: Option<u64>,
    /// Bytes assigned and captured in one template.
    pub assign_score: Option<u64>,
    /// The same, summed over the template and its partials.
    pub cumulative_assign_score: Option<u64>,
}

#[derive(Debug)]
pub(crate) struct Meter {
    limits: Limits,
    render_score: u64,
    assign_score: u64,
    cumulative_render_score: u64,
    cumulative_assign_score: u64,
    /// Inside `capture`: how much of the capture buffer has been charged already.
    captured: Option<u64>,
}

fn over(score: u64, limit: Option<u64>) -> bool {
    limit.is_some_and(|limit| score > limit)
}

fn as_score(amount: usize) -> u64 {
    u64::try_from(amount).unwrap_or(u64::MAX)
}

impl Meter {
    pub(crate) fn new(limits: Limits) -> Meter {
        Meter {
            limits,
            render_score: 0,
            assign_score: 0,
            cumulative_render_score: 0,
            cumulative_assign_score: 0,
            captured: None,
        }
    }

    pub(crate) fn render_score(&mut self, amount: usize) -> Result<(), Error> {
        self.render_score = self.render_score.saturating_add(as_score(amount));
        self.cumulative_render_score =
            self.cumulative_render_score.saturating_add(as_score(amount));
        if over(self.render_score, self.limits.render_score)
            || over(self.cumulative_render_score, self.limits.cumulative_render_score)
        {
            return Err(memory_limits());
        }
        Ok(())
    }

    pub(crate) fn tracks_assignments(&self) -> bool {
        self.limits.assign_score.is_some() || self.limits.cumulative_assign_score.is_some()
    }

    pub(crate) fn assign_score(&mut self, amount: u64) -> Result<(), Error> {
        self.assign_score = self.assign_score.saturating_add(amount);
        self.cumulative_assign_score = self.cumulative_assign_score.saturating_add(amount);
        if over(self.assign_score, self.limits.assign_score)
            || over(self.cumulative_assign_score, self.limits.cumulative_assign_score)
        {
            return Err(memory_limits());
        }
        Ok(())
    }

    /// Called after each node with the length of the buffer it wrote to. Inside `capture` the
    /// growth counts as assigned bytes, and outside it the length is held to the output limit.
    pub(crate) fn write_score(&mut self, length: usize) -> Result<(), Error> {
        let length = as_score(length);
        match self.captured {
            Some(charged) => {
                self.captured = Some(length);
                match length.checked_sub(charged) {
                    Some(growth) => self.assign_score(growth),
                    // A tag that renders its body into a buffer of its own without capturing,
                    // as `ifchanged` does, hands over a shorter one. The reference takes the
                    // difference off, and the outer buffer puts it back at its next node.
                    None => {
                        let shorter = charged.saturating_sub(length);
                        self.assign_score = self.assign_score.saturating_sub(shorter);
                        self.cumulative_assign_score =
                            self.cumulative_assign_score.saturating_sub(shorter);
                        Ok(())
                    }
                }
            }
            None if over(length, self.limits.render_length) => Err(memory_limits()),
            None => Ok(()),
        }
    }

    /// Starts a template: its own scores begin at zero, and the cumulative ones must still fit.
    pub(crate) fn reset(&mut self) -> Result<(), Error> {
        self.captured = None;
        self.render_score = 0;
        self.assign_score = 0;
        if over(self.cumulative_render_score, self.limits.cumulative_render_score)
            || over(self.cumulative_assign_score, self.limits.cumulative_assign_score)
        {
            return Err(memory_limits());
        }
        Ok(())
    }

    /// Enters a capture and gives back what to hand to [`Meter::end_capture`].
    pub(crate) fn begin_capture(&mut self) -> Option<u64> {
        self.captured.replace(0)
    }

    pub(crate) fn end_capture(&mut self, previous: Option<u64>) {
        self.captured = previous;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_assignment_limits_require_walking_assigned_values() {
        let limits = Limits {
            render_length: Some(1),
            render_score: Some(1),
            cumulative_render_score: Some(1),
            ..Limits::default()
        };
        assert!(!Meter::new(limits).tracks_assignments());
        assert!(Meter::new(Limits { assign_score: Some(0), ..limits }).tracks_assignments());
        assert!(
            Meter::new(Limits { cumulative_assign_score: Some(0), ..limits }).tracks_assignments()
        );
    }

    #[test]
    fn scores_are_per_template_and_cumulative() {
        let limits =
            Limits { render_score: Some(3), cumulative_render_score: Some(5), ..Limits::default() };
        let mut meter = Meter::new(limits);
        assert!(meter.render_score(3).is_ok());
        assert!(meter.render_score(1).is_err());
        assert!(meter.reset().is_ok());
        assert!(meter.render_score(1).is_ok());
        assert!(meter.render_score(1).is_err());
        assert!(meter.reset().is_err());
    }

    #[test]
    fn a_capture_charges_its_growth() {
        let mut meter = Meter::new(Limits { assign_score: Some(4), ..Limits::default() });
        let previous = meter.begin_capture();
        assert!(meter.write_score(3).is_ok());
        assert!(meter.write_score(4).is_ok());
        assert!(meter.write_score(5).is_err());
        meter.end_capture(previous);
        assert!(meter.write_score(1_000).is_ok());
    }

    #[test]
    fn a_buffer_rendered_aside_in_a_capture_is_charged_once() {
        let mut meter = Meter::new(Limits { assign_score: Some(12), ..Limits::default() });
        let previous = meter.begin_capture();
        assert!(meter.write_score(10).is_ok());
        // Two bytes written aside, then appended to the captured ten.
        assert!(meter.write_score(2).is_ok());
        assert!(meter.write_score(12).is_ok());
        assert!(meter.write_score(13).is_err());
        meter.end_capture(previous);
    }
}
