//! The host can terminate an invocation during a socket open. Persist the
//! returned reservation before entering the host and clear it only on success.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Retry {
    pub at: u64,
    pub minutes: u8,
    pub limited: bool,
}

impl Retry {
    pub fn reserve(&self, now: u64, scheduled: Option<u64>) -> Option<Self> {
        if self.at > now {
            return None;
        }
        let minutes = self.minutes.saturating_add(1).min(10);
        let base = scheduled
            .filter(|t| *t <= now && now - *t < 60)
            .unwrap_or(now);
        Some(Self {
            at: base.saturating_add(60 * u64::from(minutes)),
            minutes,
            limited: self.limited,
        })
    }
    pub fn connected(&self) -> Self {
        if self.limited && self.at != 0 {
            Self { at: 0, ..*self }
        } else {
            Self::default()
        }
    }
    pub fn limited(&self, now: u64) -> Self {
        let minutes = self.minutes.saturating_add(1).min(10);
        Self {
            at: now.saturating_add(60 * u64::from(minutes)),
            minutes,
            limited: true,
        }
    }
    pub fn reset(&mut self, now: u64) {
        if self.at > 0 {
            *self = Self {
                at: now.saturating_add(60),
                ..Default::default()
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn failed_attempts_follow_the_cron_minute_and_cap_at_ten() {
        let mut retry = Retry::default();
        for n in 1..=12 {
            let time = retry.at;
            retry = retry.reserve(time + 2, Some(time)).unwrap();
            assert_eq!(retry.at, time + 60 * n.min(10));
            assert!(retry.reserve(retry.at - 1, None).is_none());
        }
        retry.reset(10000);
        assert_eq!(retry.at, 10060);
        assert_eq!(retry.reserve(10060, None).unwrap().minutes, 1);
    }
    #[test]
    fn repeated_protocol_limits_survive_the_open_handshake() {
        let paused = Retry::default().limited(100);
        let healthy = paused.connected();
        assert_eq!(healthy.limited(160).at, 280);
        assert_eq!(healthy.connected(), Retry::default());
    }
}
