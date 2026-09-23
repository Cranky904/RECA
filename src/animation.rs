use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy)]
pub enum Easing {
    Linear,
    EaseOut,
    EaseInOut,
}

#[derive(Debug, Clone, Copy)]
pub struct Animation {
    started: Instant,
    duration: Duration,
    from: f32,
    to: f32,
    easing: Easing,
}

impl Animation {
    pub fn new(from: f32, to: f32, duration: Duration, easing: Easing) -> Self {
        Self {
            started: Instant::now(),
            duration,
            from,
            to,
            easing,
        }
    }
    pub fn immediate(value: f32) -> Self {
        Self::new(value, value, Duration::ZERO, Easing::Linear)
    }
    pub fn progress(self, now: Instant) -> f32 {
        if self.duration.is_zero() {
            return 1.0;
        }
        (now.saturating_duration_since(self.started).as_secs_f32() / self.duration.as_secs_f32())
            .clamp(0.0, 1.0)
    }
    pub fn value(self, now: Instant) -> f32 {
        let p = match self.easing {
            Easing::Linear => self.progress(now),
            Easing::EaseOut => 1.0 - (1.0 - self.progress(now)).powi(3),
            Easing::EaseInOut => {
                let p = self.progress(now);
                if p < 0.5 {
                    4.0 * p.powi(3)
                } else {
                    1.0 - (-2.0 * p + 2.0).powi(3) / 2.0
                }
            }
        };
        lerp(self.from, self.to, p)
    }
    pub fn finished(self, now: Instant) -> bool {
        self.progress(now) >= 1.0
    }
}

pub fn lerp(from: f32, to: f32, progress: f32) -> f32 {
    from + (to - from) * progress.clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn interpolation_is_bounded() {
        assert_eq!(lerp(2.0, 10.0, 0.5), 6.0);
        assert_eq!(lerp(2.0, 10.0, 2.0), 10.0);
    }
}
