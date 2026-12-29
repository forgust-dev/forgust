//! Pipeline schedules: standard 5-field cron in a time zone. A schedule that
//! missed slots (server down) runs once, then continues from now.

use std::collections::{HashMap, HashSet};
use std::str::FromStr;

use chrono::{DateTime, Days, Duration, NaiveDate, NaiveTime, TimeZone, Utc};
use chrono_tz::Tz;
use forgust_db::ci::{self as cidb, Schedule};
use forgust_workflows::trigger::{Cron, check_cron, read_cron};
use futures::future::try_join_all;
use serde::Serialize;
use utoipa::ToSchema;

use crate::state::AppState;

/// Parse and check a cron expression and time zone.
pub fn validate(cron: &str, tz: &str) -> Result<(), String> {
    check_cron(cron)?;
    zone(tz)?;
    Ok(())
}

pub fn zone(tz: &str) -> Result<Tz, String> {
    Tz::from_str(tz).map_err(|_| format!("unknown time zone `{tz}`"))
}

/// The first slot strictly after `after`.
pub fn next_run(cron: &str, tz: &str, after: DateTime<Utc>) -> Option<DateTime<Utc>> {
    let c = read_cron(cron).ok()?;
    slot(&c, zone(tz).ok()?, after, false)
}

/// The first slot after `at`, or at it with `inclusive`.
fn slot(cron: &Cron, zone: Tz, at: DateTime<Utc>, inclusive: bool) -> Option<DateTime<Utc>> {
    cron.find_next_occurrence(&at.with_timezone(&zone), inclusive).ok().map(|t| t.with_timezone(&Utc))
}

/// The days told of a schedule before today, and after it.
const BEFORE: usize = 7;
const AFTER: usize = 6;
/// The runs to come counted in a day: past it, there are that many or more.
const MOST: i64 = 100;

/// What a schedule did and is still to do around today, and what keeps it from it.
#[derive(Debug, Serialize, ToSchema)]
pub struct ScheduleWeeks {
    /// The last 7 days, today and the next 6.
    pub days: Vec<ScheduleDay>,
    /// Its last run, however old.
    pub last: Option<ScheduleRun>,
    /// How it fails, until it passes again.
    pub failing: Option<ScheduleFailing>,
    /// Its branch or tag is gone: it starts nothing.
    pub ref_gone: bool,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ScheduleDay {
    pub date: NaiveDate,
    /// How many times it ran that day, on its own or by hand, and how many of these failed.
    pub runs: i64,
    pub failed: i64,
    pub last: Option<ScheduleRun>,
    /// How many times it is still to run that day (100 for that many or more), and when first.
    pub planned: i64,
    pub next_at: Option<DateTime<Utc>>,
}

/// How a run went: what its pipelines, one for each workflow, say together, and the one that says it.
#[derive(Debug, Serialize, ToSchema)]
pub struct ScheduleRun {
    pub pipeline_iid: i64,
    pub status: String,
    pub ran_at: DateTime<Utc>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ScheduleFailing {
    /// How many times in a row.
    pub times: i64,
    /// The last one that failed.
    pub pipeline_iid: i64,
    /// The first of its jobs that failed (none when the workflow does not read), and how many others did.
    pub job_id: Option<i64>,
    pub job: Option<String>,
    pub more: usize,
}

impl ScheduleRun {
    /// Of a run's pipelines: their number, when each started, its id and its status.
    fn told<'a>(pipelines: impl Iterator<Item = ((i64, DateTime<Utc>), i64, &'a str)>) -> Option<Self> {
        let ((pipeline_iid, ran_at), status) = cidb::told(pipelines)?;
        Some(Self { pipeline_iid, status: status.to_owned(), ran_at })
    }
}

/// The last 7 days, today and the next 6 as they are in `zone`, each with the moment it starts, then
/// the moment the last one ends.
fn days_around(zone: Tz, now: DateTime<Utc>) -> (Vec<NaiveDate>, Vec<DateTime<Utc>>) {
    let first = now.with_timezone(&zone).date_naive() - Days::new(BEFORE as u64);
    let dates: Vec<NaiveDate> = first.iter_days().take(BEFORE + 1 + AFTER + 1).collect();
    let starts = dates
        .iter()
        .map(|d| {
            // a day whose midnight the clocks skip starts when they stop skipping
            let midnight = d.and_time(NaiveTime::MIN);
            let start = (0..4).find_map(|h| zone.from_local_datetime(&(midnight + Duration::minutes(30 * h))).earliest());
            start.map_or_else(|| midnight.and_utc(), |t| t.with_timezone(&Utc))
        })
        .collect();
    (dates, starts)
}

/// How many times `s` is still to run on each day from today on, and when first: `starts` are these
/// days' first moments, then the end of the last.
fn to_come(s: &Schedule, starts: &[DateTime<Utc>], now: DateTime<Utc>) -> Vec<(i64, Option<DateTime<Utc>>)> {
    let cron = read_cron(&s.cron).ok().zip(zone(&s.cron_timezone).ok());
    let mut next = s.next_run_at.filter(|_| s.active);
    let mut days = Vec::new();
    for end in &starts[1..] {
        let first = next.filter(|t| t < end);
        let mut count = 0;
        while let (Some(t), Some((cron, zone))) = (next.filter(|t| t < end), &cron) {
            count += 1;
            // one that is late (the server was down) runs once, then goes on from now
            next = if count < MOST { slot(cron, *zone, t.max(now), false) } else { slot(cron, *zone, *end, true) };
        }
        days.push((count, first));
    }
    days
}

/// The weeks around today of each of a project's schedules, in the days of `zone`.
pub async fn weeks(state: &AppState, project_id: i64, list: &[Schedule], zone: Tz) -> anyhow::Result<HashMap<i64, ScheduleWeeks>> {
    let now = Utc::now();
    let (dates, starts) = days_around(zone, now);
    let refs: HashSet<&str> = list.iter().map(|s| s.git_ref.as_str()).collect();
    let known =
        try_join_all(refs.into_iter().map(|r| async move { anyhow::Ok((r, super::resolve_ref(state, project_id, r).await?.is_some())) }));
    let (ran, last, failing, known) = tokio::try_join!(
        async { Ok(cidb::schedule_days(&state.db, project_id, &starts[..=BEFORE]).await?) },
        async { Ok(cidb::last_schedule_runs(&state.db, project_id).await?) },
        async { Ok(cidb::failing_schedules(&state.db, project_id).await?) },
        known
    )?;
    let known: HashMap<&str, bool> = known.into_iter().collect();
    let jobs = cidb::failed_jobs(&state.db, &failing.iter().map(|f| f.pipeline_id).collect::<Vec<_>>()).await?;
    let around = |s: &Schedule| {
        let ref_gone = !known[s.git_ref.as_str()];
        let mut planned = vec![(0, None); BEFORE];
        planned.extend(if ref_gone { vec![(0, None); 1 + AFTER] } else { to_come(s, &starts[BEFORE..], now) });
        let days = dates.iter().zip(planned).zip(1..).map(|((date, (planned, next_at)), day)| {
            let last: Vec<_> = ran.iter().filter(|r| r.schedule_id == s.id && r.day == day).collect();
            ScheduleDay {
                date: *date,
                runs: last.first().map_or(0, |r| r.runs),
                failed: last.first().map_or(0, |r| r.failed),
                last: ScheduleRun::told(last.iter().map(|r| ((r.iid, r.created_at), r.id, r.status.as_str()))),
                planned,
                next_at,
            }
        });
        let failing = failing.iter().find(|f| f.schedule_id == s.id).map(|f| {
            let jobs: Vec<_> = jobs.iter().filter(|j| j.pipeline_iid == f.pipeline_iid).collect();
            ScheduleFailing {
                times: f.times,
                pipeline_iid: f.pipeline_iid,
                job_id: jobs.first().map(|j| j.id),
                job: jobs.first().map(|j| j.name.clone()),
                more: jobs.len().saturating_sub(1),
            }
        });
        let last = last.iter().filter(|r| r.schedule_id == s.id);
        let last = ScheduleRun::told(last.map(|r| ((r.iid, r.created_at), r.id, r.status.as_str())));
        (s.id, ScheduleWeeks { days: days.collect(), last, failing, ref_gone })
    };
    Ok(list.iter().map(around).collect())
}

/// Run every due schedule once (called each minute by the CI sweep).
pub async fn run_due(state: &AppState) -> anyhow::Result<()> {
    loop {
        let mut tx = state.db.begin().await?;
        let due = forgust_db::ci::due_schedules(&mut tx, 20).await?;
        if due.is_empty() {
            return Ok(());
        }
        let now = Utc::now();
        // move every claimed schedule forward first: a slow pipeline creation
        // never makes another worker pick the same slot
        for s in &due {
            forgust_db::ci::schedule_ran(&mut *tx, s.id, next_run(&s.cron, &s.cron_timezone, now), None).await?;
        }
        tx.commit().await?;
        for s in due {
            match run(state, &s).await {
                Ok(Some(pid)) => forgust_db::ci::schedule_ran(&state.db, s.id, next_run(&s.cron, &s.cron_timezone, now), Some(pid)).await?,
                Ok(None) => {}
                Err(e) => tracing::warn!(schedule = s.id, project_id = s.project_id, error = %e, "scheduled pipeline not created"),
            }
        }
    }
}

/// Create the schedule's pipeline now, as its owner. None when nothing ran.
/// A schedule whose owner is gone, blocked or no longer allowed to run
/// pipelines for its ref is turned off (as in GitLab): a Maintainer takes it
/// over to turn it on again.
pub async fn run(state: &AppState, s: &forgust_db::ci::Schedule) -> anyhow::Result<Option<i64>> {
    let Some(project) = forgust_db::projects::find(&state.db, s.project_id).await? else { return Ok(None) };
    let user = match s.owner_id {
        Some(owner) => forgust_db::users::find(&state.db, owner).await?,
        None => None,
    };
    let Some(user) = user.filter(|u| u.is_active()) else {
        forgust_db::ci::deactivate_schedule(&state.db, s.id).await?;
        anyhow::bail!("the schedule has no active owner: turned off");
    };
    let Some((sha, tag)) = crate::ci::resolve_ref(state, project.id, &s.git_ref).await? else {
        anyhow::bail!("ref {} does not exist", s.git_ref);
    };
    let principal = crate::auth::Principal::User { user: user.clone(), scopes: None };
    if !crate::ci::may_run(state, &principal, &project, &s.git_ref, tag).await? {
        forgust_db::ci::deactivate_schedule(&state.db, s.id).await?;
        anyhow::bail!("the owner can no longer run pipelines for {}: turned off", s.git_ref);
    }
    let variables: Vec<(String, String)> = match &s.variables_enc {
        Some(enc) => state.secrets.decrypt_json(enc)?,
        None => Vec::new(),
    };
    let created = crate::ci::pipeline::create(
        state,
        crate::ci::pipeline::Trigger {
            tag,
            schedule_id: Some(s.id),
            workflow: s.workflow.as_deref(),
            variables,
            ..crate::ci::pipeline::Trigger::new(project.id, &s.git_ref, &sha, "schedule", Some(user.id))
        },
    )
    .await?;
    Ok(created.id())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cron_in_a_time_zone() {
        assert!(validate("0 3 * * 1-5", "Europe/Paris").is_ok());
        assert!(validate("0 0 3 * * *", "UTC").is_err(), "no seconds field");
        assert!(validate("61 * * * *", "UTC").is_err());
        assert!(validate("0 3 * * *", "Mars/Olympus").is_err());
        // 03:00 in Paris (UTC+1 in November) is 02:00 UTC
        let after = DateTime::parse_from_rfc3339("2026-11-09T12:00:00Z").unwrap().with_timezone(&Utc);
        let next = next_run("0 3 * * *", "Europe/Paris", after).unwrap();
        assert_eq!(next.to_rfc3339(), "2026-11-10T02:00:00+00:00");
        // what is accepted has a next time too
        assert!(validate("5/10 * * * *", "UTC").is_ok());
        assert_eq!(next_run("5/10 * * * *", "UTC", after).unwrap().to_rfc3339(), "2026-11-09T12:05:00+00:00");
    }

    fn at(s: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
    }

    /// How many times a line runs on each day from today on, from its own next slot after `now`.
    fn counts(cron: &str, tz: &str, days_in: &str, now: &str) -> Vec<i64> {
        let now = at(now);
        let s = Schedule {
            id: 1,
            project_id: 1,
            description: String::new(),
            git_ref: "main".into(),
            cron: cron.into(),
            cron_timezone: tz.into(),
            active: true,
            owner_id: None,
            owner_username: None,
            variables_enc: None,
            next_run_at: next_run(cron, tz, now),
            last_pipeline_id: None,
            created_at: now,
            workflow_file: None,
            workflow: None,
        };
        let (_, starts) = days_around(zone(days_in).unwrap(), now);
        to_come(&s, &starts[BEFORE..], now).into_iter().map(|(n, _)| n).collect()
    }

    #[test]
    fn days_to_come() {
        let (dates, starts) = days_around(zone("Europe/Paris").unwrap(), at("2026-12-29T23:30:00Z"));
        assert_eq!((dates.len(), starts.len()), (15, 15));
        // half past midnight there: already the 30th
        assert_eq!((dates[0].to_string(), dates[BEFORE].to_string()), ("2026-12-23".into(), "2026-12-30".into()));
        assert_eq!(starts[BEFORE].to_rfc3339(), "2026-12-29T23:00:00+00:00");

        // a Tuesday noon: today's is past, the week-end has none
        assert_eq!(counts("0 3 * * 1-5", "UTC", "UTC", "2026-12-29T12:00:00Z"), [0, 1, 1, 1, 0, 0, 1]);
        assert_eq!(counts("0 */6 * * *", "UTC", "UTC", "2026-12-29T12:00:00Z"), [1, 4, 4, 4, 4, 4, 4]);
        // 03:00 in Tokyo is the evening before in Paris: the days are the reader's
        assert_eq!(counts("0 3 1 * *", "Asia/Tokyo", "Europe/Paris", "2026-12-29T12:00:00Z"), [0, 0, 1, 0, 0, 0, 0]);
        // the days the clocks change, one hour more or one less
        assert_eq!(counts("0 * * * *", "UTC", "Europe/Paris", "2026-10-22T22:30:00Z")[..4], [23, 24, 25, 24]);
        assert_eq!(counts("0 * * * *", "UTC", "Europe/Paris", "2027-03-26T23:30:00Z")[..3], [23, 23, 24]);
        // where they change at midnight, the day starts an hour later
        assert_eq!(
            days_around(zone("Asia/Beirut").unwrap(), at("2027-03-28T10:00:00Z")).1[BEFORE].to_rfc3339(),
            "2027-03-27T22:00:00+00:00"
        );
        // counted up to a hundred
        assert_eq!(counts("* * * * *", "UTC", "UTC", "2026-12-29T23:00:00Z"), [59, 100, 100, 100, 100, 100, 100]);
    }
}
