//! Waiting for a job's service to be healthy: when it is checked, and what
//! its job is told. How it is checked is each executor's.

use std::time::Duration;

use forgust_runner_protocol::job::{HealthCheck, Service};
use forgust_runner_protocol::message::FailureReason;
use tokio::time::Instant;

use crate::agent_session::{Failure, fail};
use crate::executor::Log;

/// A service being waited for.
pub(crate) struct Waiting<'a> {
    service: &'a Service,
    health: &'a HealthCheck,
    log: &'a Log,
    start: Instant,
    /// When the check being made began, since the start.
    from: Duration,
    checks: HealthWait,
}

impl<'a> Waiting<'a> {
    pub(crate) fn new(service: &'a Service, health: &'a HealthCheck, log: &'a Log) -> Self {
        log.line(&format!("Waiting for service {} to be healthy", service.name));
        Self { service, health, log, start: Instant::now(), from: Duration::ZERO, checks: HealthWait::new(health) }
    }

    /// A check begins.
    pub(crate) fn checking(&mut self) {
        self.from = self.start.elapsed();
    }

    pub(crate) fn healthy(&self) {
        self.log.line(&format!("Service {} is healthy", self.service.name));
    }

    /// The check failed: how long until the next; None, that was the last.
    pub(crate) fn failed(&mut self) -> Option<Duration> {
        let wait = self.checks.failed(self.from, self.start.elapsed());
        (self.checks.failures <= self.health.retries).then_some(wait)
    }

    /// It isn't running any more; `output`, the last it printed.
    pub(crate) fn stopped(&self, why: impl std::fmt::Display, output: &str) -> Failure {
        let name = &self.service.name;
        fail(FailureReason::ServiceUnhealthy, format!("service {name} stopped before it was healthy ({why}). Its last output:\n{output}"))
    }

    pub(crate) fn gave_up(&self, output: &str) -> Failure {
        let (name, check, failures) = (&self.service.name, self.health.command.join(" "), self.checks.failures);
        let why = format!("service {name} never became healthy (`{check}` failed {failures} times). Its last output:\n{output}");
        fail(FailureReason::ServiceUnhealthy, why)
    }
}

/// The first wait between two checks of a starting service.
const HEALTH_FIRST_WAIT: Duration = Duration::from_millis(100);

/// When to check a starting service again: soon at first, then less and less
/// often, up to its `interval`, so a job goes on as its service is ready
/// rather than at the next interval. A failure counts against `retries` only
/// when its check began an `interval` after the last that did, as if checked no
/// more often: the quick checks leave a slow service, even one whose checks
/// hang until their `timeout`, all the time it's given.
struct HealthWait {
    interval: Duration,
    start_period: Duration,
    next: Duration,
    /// When the last failure that counts was, since the start.
    counted: Option<Duration>,
    failures: u32,
}

impl HealthWait {
    fn new(h: &HealthCheck) -> Self {
        let interval = Duration::from_millis(h.interval_ms).max(HEALTH_FIRST_WAIT);
        Self { interval, start_period: Duration::from_millis(h.start_period_ms), next: HEALTH_FIRST_WAIT, counted: None, failures: 0 }
    }

    /// A check begun `from` after the start failed `at` after it: how long
    /// until the next one.
    fn failed(&mut self, from: Duration, at: Duration) -> Duration {
        if at >= self.start_period && self.counted.is_none_or(|c| from >= c + self.interval) {
            self.counted = Some(at);
            self.failures += 1;
        }
        let wait = self.next;
        self.next = (wait * 3 / 2).min(self.interval);
        wait
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_starting_service_is_checked_often_and_given_as_long() {
        let ms = Duration::from_millis;
        let health = |interval_ms, start_period_ms, retries| HealthCheck {
            command: vec!["true".into()],
            interval_ms,
            timeout_ms: 5_000,
            retries,
            start_period_ms,
        };
        // when it's checked, each check taking `takes`, until it's given up on
        let checks_of = |h: &HealthCheck, takes: Duration| {
            let (mut w, mut at, mut all) = (HealthWait::new(h), Duration::ZERO, vec![]);
            loop {
                all.push(at);
                at += takes;
                let wait = w.failed(at - takes, at);
                assert!(wait <= w.interval, "{wait:?}");
                if w.failures > h.retries {
                    return all;
                }
                at += wait;
            }
        };
        let checks = |h: &HealthCheck| checks_of(h, ms(50));
        let h = health(2_000, 0, 30);
        let all = checks(&h);
        // ready after a second or so, as a database: seen within half of that
        for ready in [ms(300), ms(1_000), ms(2_500)] {
            let seen = *all.iter().find(|at| **at >= ready).unwrap();
            assert!(seen - ready <= ready / 2 + ms(50), "ready at {ready:?}, seen at {seen:?}");
        }
        // 31 failures an interval apart, as when it was checked only then
        assert!(*all.last().unwrap() >= ms(30 * 2_050), "{:?}", all.last());
        // nor sooner when each hangs until its timeout
        assert!(*checks_of(&health(5_000, 0, 3), ms(5_000)).last().unwrap() >= ms(3 * 10_000));
        // nothing counts before the start period
        assert!(*checks(&health(1_000, 20_000, 2)).last().unwrap() >= ms(20_000 + 2 * 1_050));
        // checked as often as asked when that's more often
        assert!(checks(&health(100, 0, 5)).windows(2).all(|w| w[1] - w[0] == ms(150)));
    }
}
