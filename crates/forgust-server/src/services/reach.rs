//! How far a change got, once it is merged: the first release that has it, and the environments it runs
//! in, since when.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use forgust_db::environments::{self as edb, Deployment, Environment, EnvironmentSummary, Went};
use forgust_db::projects::Project;
use forgust_db::releases::{self as rdb, Out};
use serde::Serialize;
use sha2::{Digest, Sha256};

use super::graph::kept;
use crate::error::ApiResult;
use crate::state::{AppState, ResponseCache};

/// The deployments read of each environment: past them, nothing says since when it has had the change.
const DEPLOYMENTS: i64 = 1000;
/// The releases read, the newest ones: past them, nothing says which was the first to have it.
const RELEASES: i64 = 5000;

/// Whether an environment follows its project's default branch, from what runs there (or while nothing does,
/// its newest deployment): production does, and so does one deployed from that branch or from a tag. A review
/// app holds what the branch does not have yet.
pub fn follows(e: &Environment, d: Option<&Deployment>, main: Option<&str>) -> bool {
    e.tier == "production" || d.is_some_and(|d| of_main(d, main))
}

/// Whether what is deployed is the default branch, or a tag.
fn of_main(d: &Deployment, main: Option<&str>) -> bool {
    d.tag || main == Some(&d.git_ref)
}

/// How a change stands in an environment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Standing {
    /// What runs there has it, since then: not known of one that was there before all that is read.
    Here(Option<DateTime<Utc>>),
    /// It ran there, until a deployment that does not have it took its place.
    Until(DateTime<Utc>),
    NotYet,
}

impl Standing {
    /// From whether each deployment has it, and when it went through, the newest first: `all` there are, or
    /// the last ones.
    fn of(deployments: impl IntoIterator<Item = (bool, DateTime<Utc>)>, all: bool) -> Self {
        let mut deployments = deployments.into_iter();
        let Some((here, mut since)) = deployments.next() else { return Self::NotYet };
        for (has, at) in deployments {
            if has != here {
                // what it changed, it changed at the oldest of those alike
                return if here { Self::Here(Some(since)) } else { Self::Until(since) };
            }
            since = at;
        }
        match here {
            true => Self::Here(all.then_some(since)),
            false => Self::NotYet,
        }
    }
}

/// Where a deployment that would bring a change is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ReachNext {
    /// Its job waits for someone to start it.
    ToStart,
    /// Its job waits for its turn, its time or a runner.
    Queued,
    Running,
    Failed,
}

impl ReachNext {
    /// The newest deployment of an environment, of the default branch or a tag, while it did not go through.
    fn of(e: &EnvironmentSummary, main: Option<&str>) -> Option<(Self, String)> {
        let d = e.last_deployment.as_ref().filter(|d| of_main(d, main))?;
        let next = match d.status.as_str() {
            _ if e.to_start => Self::ToStart,
            "created" | "blocked" => Self::Queued,
            "running" => Self::Running,
            "failed" => Self::Failed,
            _ => return None,
        };
        Some((next, d.sha.clone()))
    }
}

pub struct Reach {
    /// The first release that has it.
    pub release: Option<Out>,
    /// Whether the project releases at all: a change without a release waits for the next one.
    pub releases: bool,
    /// Production first, then as they come after it.
    pub environments: Vec<Place>,
}

/// An environment, how a change stands there and, where it is not, the deployment that would bring it.
pub struct Place {
    pub environment: Environment,
    pub standing: Standing,
    pub next: Option<ReachNext>,
}

/// How far a change got, by any of the commits that brought it to a branch.
pub async fn reach(state: &AppState, p: &Project, commits: &[String]) -> ApiResult<Reach> {
    let main = p.default_branch.as_deref();
    let environments = async {
        let mut conn = state.db.acquire().await?;
        let mut all = edb::list(&mut conn, p.id, Some("available")).await?;
        all.retain(|e| follows(&e.environment, e.live.as_ref().or(e.last_deployment.as_ref()), main));
        let ids: Vec<i64> = all.iter().map(|e| e.environment.id).collect();
        Ok::<_, crate::error::ApiError>((all, edb::went(&mut *conn, &ids, DEPLOYMENTS).await?))
    };
    let releases = async { Ok(rdb::out(&state.db, p.id, RELEASES).await?) };
    let ((environments, went), releases) = tokio::try_join!(environments, releases)?;

    let tags: Vec<String> = releases.iter().map(|r| r.tag_name.clone()).collect();
    let tags: HashMap<String, String> = state.storage.tags_in(p.id, None, &tags).await?.into_iter().collect();
    let next: HashMap<i64, (ReachNext, String)> =
        environments.iter().filter_map(|e| Some((e.environment.id, ReachNext::of(e, main)?))).collect();
    let deployed = went.iter().map(|d| &d.sha).chain(next.values().map(|(_, sha)| sha));
    let mut among: Vec<String> = tags.values().chain(deployed).cloned().collect();
    among.sort();
    among.dedup();
    // thousands of them may be asked about
    let asked = hex::encode(Sha256::digest(among.concat()));
    let mut having: HashSet<String> = HashSet::new();
    for commit in commits {
        let read = async { Ok(state.storage.having(p.id, commit, &among).await?) };
        having.extend(kept(state, ResponseCache::key(p.id, "having", &[commit, &asked]), read).await?);
    }

    let mut of: HashMap<i64, Vec<Went>> = HashMap::new();
    for d in went {
        of.entry(d.environment_id).or_default().push(d);
    }
    let mut environments: Vec<Place> = environments
        .into_iter()
        .map(|EnvironmentSummary { environment, .. }| {
            let its = of.remove(&environment.id).unwrap_or_default();
            let standing = Standing::of(its.iter().map(|d| (having.contains(&d.sha), d.at)), its.len() < DEPLOYMENTS as usize);
            let next = next.get(&environment.id).filter(|(_, sha)| having.contains(sha) && !matches!(standing, Standing::Here(_)));
            Place { next: next.map(|(next, _)| *next), environment, standing }
        })
        .collect();
    environments.sort_by_key(|p| closeness(&p.environment.tier));

    let whole = releases.len() < RELEASES as usize;
    let has = |r: &Out| tags.get(&r.tag_name).is_some_and(|c| having.contains(c));
    // the newest first: the first that has it is the last of them, unless an older one than all that is read may have it too
    let known = whole || !releases.last().is_some_and(has);
    Ok(Reach { releases: known && !releases.is_empty(), release: releases.into_iter().rev().find(has).filter(|_| known), environments })
}

/// From the one that matters most, as `ci::environments::tier_of` names them.
const TIERS: [&str; 4] = ["production", "staging", "testing", "development"];

/// How far from production an environment of this tier is.
pub fn closeness(tier: &str) -> usize {
    TIERS.iter().position(|t| *t == tier).unwrap_or(TIERS.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn since_when_what_runs_there_has_it() {
        let at = |n: i64| DateTime::from_timestamp(n, 0).unwrap();
        // the newest first, each with the time it went through
        let of = |has: &[bool], all: bool| Standing::of(has.iter().enumerate().map(|(i, h)| (*h, at((has.len() - i) as i64))), all);
        assert_eq!(of(&[], true), Standing::NotYet);
        assert_eq!(of(&[false, false], true), Standing::NotYet);
        assert_eq!(of(&[true, true, false], true), Standing::Here(Some(at(2))));
        // there from the first deployment on
        assert_eq!(of(&[true, true], true), Standing::Here(Some(at(1))));
        // deployed, taken back, deployed again: since the last time
        assert_eq!(of(&[true, false, true, false], true), Standing::Here(Some(at(4))));
        assert_eq!(of(&[false, false, true, true, false], true), Standing::Until(at(4)));
        // there before all that is read
        assert_eq!(of(&[true, true], false), Standing::Here(None));
        assert_eq!(of(&[true, false], false), Standing::Here(Some(at(2))));
    }
}
