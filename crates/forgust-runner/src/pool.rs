//! The warm pool's bookkeeping (RUN-13): how many containers to have made
//! and started ahead, per image, for the next jobs. The executor holds the
//! containers; this says which to make, which to give a job, which to drop.
//!
//! An image used in the last `idle` gets as many as its jobs ran at once in
//! that time (one at least), all images together at most `cap` (the
//! runner's slots). Each container serves one job, then goes.

use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, Instant};

pub(crate) struct Pool<T> {
    idle: Duration,
    cap: usize,
    demand: HashMap<String, Demand>,
    /// Made and started, by image, the oldest first.
    ready: BTreeMap<String, Vec<T>>,
    /// Being made, by image.
    filling: HashMap<String, usize>,
    /// The runner stops: nothing more is made, nor kept.
    closed: bool,
}

struct Demand {
    running: usize,
    /// The most jobs that ran at once since `peak_since`.
    peak: usize,
    peak_since: Instant,
    /// When a job of the image last started or ended.
    last: Instant,
}

impl<T> Pool<T> {
    pub(crate) fn new(idle: Duration, cap: usize) -> Self {
        Self { idle, cap, demand: HashMap::new(), ready: BTreeMap::new(), filling: HashMap::new(), closed: false }
    }

    /// A job of `image` starts: a ready container that `fits` (made of the
    /// image the job pulled), if there's one. Those that don't fit are
    /// handed back to be removed.
    pub(crate) fn start(&mut self, image: &str, now: Instant, fits: impl Fn(&T) -> bool) -> (Option<T>, Vec<T>) {
        let d = self.demand.entry(image.to_owned()).or_insert(Demand { running: 0, peak: 0, peak_since: now, last: now });
        d.running += 1;
        if now.duration_since(d.peak_since) > self.idle {
            (d.peak, d.peak_since) = (d.running, now);
        } else {
            d.peak = d.peak.max(d.running);
        }
        d.last = now;
        let Some(ready) = self.ready.get_mut(image) else { return (None, vec![]) };
        let (fit, unfit): (Vec<_>, Vec<_>) = std::mem::take(ready).into_iter().partition(|t| fits(t));
        *ready = fit;
        // the oldest first: the others stay warm longer
        let taken = (!ready.is_empty()).then(|| ready.remove(0));
        (taken, unfit)
    }

    /// A job of `image` ended.
    pub(crate) fn ended(&mut self, image: &str, now: Instant) {
        if let Some(d) = self.demand.get_mut(image) {
            d.running = d.running.saturating_sub(1);
            d.last = now;
        }
    }

    /// How many `image` should have ready.
    fn target(&self, image: &str, now: Instant) -> usize {
        match self.demand.get(image) {
            Some(d) if now.duration_since(d.last) <= self.idle => d.peak.max(1),
            _ => 0,
        }
    }

    fn have(&self, image: &str) -> usize {
        self.ready.get(image).map_or(0, Vec::len) + self.filling.get(image).copied().unwrap_or(0)
    }

    /// The containers to make now, one image per entry, each counted as
    /// being made until [`Pool::filled`].
    pub(crate) fn wanted(&mut self, now: Instant) -> Vec<String> {
        if self.closed {
            return vec![];
        }
        let mut total: usize = self.ready.values().map(Vec::len).sum::<usize>() + self.filling.values().sum::<usize>();
        let mut images: Vec<&String> = self.demand.keys().collect();
        images.sort();
        let mut out = Vec::new();
        for image in images {
            let missing = self.target(image, now).saturating_sub(self.have(image));
            for _ in 0..missing {
                if total >= self.cap {
                    break;
                }
                total += 1;
                out.push(image.clone());
            }
        }
        for image in &out {
            *self.filling.entry(image.clone()).or_default() += 1;
        }
        out
    }

    /// A container of `image` asked for by [`Pool::wanted`] is made (or
    /// couldn't be: None). When the pool closed meanwhile, it's handed back,
    /// still counted as being made until removed (`filled` with None).
    pub(crate) fn filled(&mut self, image: &str, made: Option<T>) -> Option<T> {
        if let Some(t) = made {
            if self.closed {
                return Some(t);
            }
            self.ready.entry(image.to_owned()).or_default().push(t);
        }
        if let Some(n) = self.filling.get_mut(image) {
            *n = n.saturating_sub(1);
        }
        None
    }

    /// Containers being made.
    pub(crate) fn filling(&self) -> usize {
        self.filling.values().sum()
    }

    /// The ready containers no longer wanted: of images unused for `idle`,
    /// and those past an image's target. Images long unused are forgotten.
    pub(crate) fn expire(&mut self, now: Instant) -> Vec<T> {
        let mut out = Vec::new();
        let images: Vec<String> = self.ready.keys().cloned().collect();
        for image in images {
            let target = self.target(&image, now);
            let ready = self.ready.get_mut(&image).expect("listed");
            while ready.len() > target {
                // the newest stay
                out.push(ready.remove(0));
            }
            if ready.is_empty() {
                self.ready.remove(&image);
            }
        }
        let idle = self.idle;
        self.demand
            .retain(|image, d| d.running > 0 || now.duration_since(d.last) <= idle || self.filling.get(image).is_some_and(|n| *n > 0));
        out
    }

    /// Every ready container, for the runner's end: nothing is made or
    /// kept from now on.
    pub(crate) fn drain(&mut self) -> Vec<T> {
        self.closed = true;
        std::mem::take(&mut self.ready).into_values().flatten().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_image_used_gets_as_many_as_ran_at_once() {
        let t0 = Instant::now();
        let mut p: Pool<u32> = Pool::new(Duration::from_secs(600), 4);
        assert!(p.wanted(t0).is_empty(), "nothing ran yet");
        // three jobs of alpine at once, one of rust
        for _ in 0..3 {
            assert_eq!(p.start("alpine", t0, |_| true).0, None);
        }
        p.start("rust", t0, |_| true);
        let wanted = p.wanted(t0);
        assert_eq!(wanted, ["alpine", "alpine", "alpine", "rust"]);
        assert!(p.wanted(t0).is_empty(), "being made already");
        for (n, image) in wanted.iter().enumerate() {
            assert_eq!(p.filled(image, Some(n as u32)), None);
        }
        // the next job takes the oldest; one is made again
        let (taken, unfit) = p.start("alpine", t0, |_| true);
        assert_eq!((taken, unfit), (Some(0), vec![]));
        assert_eq!(p.wanted(t0), ["alpine"]);
    }

    #[test]
    fn the_cap_and_the_idle_time_bound_it() {
        let t0 = Instant::now();
        let idle = Duration::from_secs(60);
        let mut p: Pool<u32> = Pool::new(idle, 2);
        for _ in 0..5 {
            p.start("alpine", t0, |_| true);
        }
        assert_eq!(p.wanted(t0).len(), 2, "never more than the slots");
        p.filled("alpine", Some(1));
        p.filled("alpine", None);
        assert_eq!(p.wanted(t0).len(), 1, "a failed one is asked for again");
        p.filled("alpine", Some(2));
        for _ in 0..5 {
            p.ended("alpine", t0);
        }
        assert!(p.expire(t0 + idle / 2).is_empty());
        // unused for longer than `idle`: all go, and the image is forgotten
        let later = t0 + idle * 2;
        let mut gone = p.expire(later);
        gone.sort();
        assert_eq!(gone, [1, 2]);
        assert!(p.wanted(later).is_empty());
        // the peak starts over after `idle`: one job at a time now
        p.start("alpine", later, |_| true);
        p.ended("alpine", later);
        assert_eq!(p.wanted(later).len(), 1);
    }

    #[test]
    fn containers_of_another_image_build_are_handed_back() {
        let t0 = Instant::now();
        let mut p: Pool<(&str, u32)> = Pool::new(Duration::from_secs(600), 4);
        p.start("app:latest", t0, |_| true);
        p.wanted(t0);
        p.filled("app:latest", Some(("old", 1)));
        // `pull_policy = always` brought a new build of the tag
        let (taken, unfit) = p.start("app:latest", t0, |(id, _)| *id == "new");
        assert_eq!((taken, unfit), (None, vec![("old", 1)]));
        // two jobs of it ran at once
        assert_eq!(p.wanted(t0).len(), 2);
        assert_eq!((p.drain(), p.filling()), (vec![], 2));
        // made while the runner stopped: handed back, nothing more asked for
        assert_eq!(p.filled("app:latest", Some(("new", 2))), Some(("new", 2)));
        assert_eq!(p.filling(), 2, "until it's removed");
        assert_eq!(p.filled("app:latest", None), None);
        assert_eq!(p.filled("app:latest", None), None);
        assert_eq!((p.filling(), p.wanted(t0)), (0, vec![]));
    }
}
