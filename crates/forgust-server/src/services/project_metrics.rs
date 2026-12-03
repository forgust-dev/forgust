//! A project's analytics in the instance's Prometheus metrics, when its
//! Maintainers turn it on (`projects.metrics_export`): worked out every 15
//! minutes by a scheduled job over the last 30 days, kept in the database, and
//! added to `/metrics` as gauges labelled with the project's path. Only
//! projects that export have a label, so the series stay few.

use std::fmt::Write as _;

use chrono::{Duration, Utc};
use forgust_db::project_metrics::{self as db, Sample};

use crate::state::AppState;

/// The most projects one run works out.
pub const MAX_PROJECTS: i64 = 1000;
/// The period the numbers cover, in days.
pub const PERIOD_DAYS: i64 = 30;

/// Every metric, with its help text.
pub const METRICS: &[(&str, &str)] = &[
    ("issue_first_response_seconds", "Median time to the first answer to an issue opened in the last 30 days."),
    ("merge_request_first_review_seconds", "Median time to the first review of a merge request opened in the last 30 days."),
    ("merge_request_time_to_merge_seconds", "Median time from opening to merge of the merge requests merged in the last 30 days."),
    ("open_issues", "Open issues (confidential ones left out)."),
    ("open_merge_requests", "Open merge requests."),
    ("pipeline_duration_seconds", "Duration of the pipelines of the last 30 days that passed or failed, by quantile."),
    ("pipelines_30d", "Pipelines of the last 30 days, by status (passed or failed)."),
    ("coverage_percent", "The default branch's latest coverage."),
    ("contributors_30d", "People who committed to the default branch in the last 30 days, bots left out."),
];

fn sample(name: &str, labels: &[(&str, &str)], value: Option<f64>) -> Option<Sample> {
    value.map(|value| Sample { name: name.into(), labels: labels.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(), value })
}

/// A project's numbers, from the queries of its Analytics page that give them.
pub async fn samples(state: &AppState, project_id: i64) -> anyhow::Result<Vec<Sample>> {
    let since = Utc::now() - Duration::days(PERIOD_DAYS);
    let ids = [project_id];
    let issues = forgust_db::analytics::issue_health(&state.db, &ids, since).await?;
    let mrs = forgust_db::analytics::merge_request_health(&state.db, &ids, since).await?;
    let (open_issues, open_mrs) = forgust_db::analytics::open_age(&state.db, &ids).await?;
    let ci = forgust_db::analytics_ci::pipeline_totals(&state.db, &ids, since, "all").await?;
    let coverage = forgust_db::analytics::default_branch_coverage(&state.db, project_id).await?;
    let authors = forgust_db::analytics_people::author_count(&state.db, project_id, since).await?;
    if authors.is_none() {
        // never counted (or to count again after an upgrade): the next run has it
        crate::services::contributors::queue(state, project_id).await;
    }
    let open = |a: &forgust_db::analytics::OpenAge| (a.week + a.month + a.quarter + a.year + a.older) as f64;
    Ok([
        sample("issue_first_response_seconds", &[], issues.first_response.p50),
        sample("merge_request_first_review_seconds", &[], mrs.first_review.p50),
        sample("merge_request_time_to_merge_seconds", &[], mrs.time_to_merge.p50),
        sample("open_issues", &[], Some(open(&open_issues))),
        sample("open_merge_requests", &[], Some(open(&open_mrs))),
        sample("pipeline_duration_seconds", &[("quantile", "0.5")], ci.duration.p50),
        sample("pipeline_duration_seconds", &[("quantile", "0.95")], ci.duration.p95),
        sample("pipelines_30d", &[("status", "success")], Some(ci.success as f64)),
        sample("pipelines_30d", &[("status", "failed")], Some(ci.failed as f64)),
        sample("coverage_percent", &[], coverage),
        sample("contributors_30d", &[], authors.map(|n| n as f64)),
    ]
    .into_iter()
    .flatten()
    .collect())
}

/// Work out the numbers of one project, or of every project that exports.
pub async fn refresh(state: &AppState, only: Option<i64>) -> anyhow::Result<()> {
    let ids = match only {
        Some(id) => vec![id],
        None => db::exporting(&state.db, MAX_PROJECTS).await?,
    };
    for id in ids {
        // one project that fails does not hold back the others
        let done = match samples(state, id).await {
            Ok(s) => db::store(&state.db, id, &s).await.map_err(anyhow::Error::from),
            Err(e) => Err(e),
        };
        if let Err(e) = done {
            tracing::warn!(project_id = id, error = %e, "project metrics not worked out");
        }
    }
    Ok(())
}

/// A label value in the exposition format.
fn escape(v: &str) -> String {
    v.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n")
}

/// The exported projects' numbers in Prometheus text format, a metric's help and type once.
pub fn render(rows: &[(String, Vec<Sample>)]) -> String {
    let mut out = String::new();
    for (name, help) in METRICS {
        let lines: Vec<(&String, &Sample)> =
            rows.iter().flat_map(|(path, s)| s.iter().filter(|x| x.name == *name).map(move |x| (path, x))).collect();
        if lines.is_empty() {
            continue;
        }
        let _ = writeln!(out, "# HELP forgust_project_{name} {help}\n# TYPE forgust_project_{name} gauge");
        for (path, s) in lines {
            let mut labels = format!("project=\"{}\"", escape(path));
            for (k, v) in &s.labels {
                let _ = write!(labels, ",{k}=\"{}\"", escape(v));
            }
            let _ = writeln!(out, "forgust_project_{name}{{{labels}}} {}", s.value);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_each_metric_once_with_escaped_labels() {
        let s = |name: &str, labels: &[(&str, &str)], value: f64| Sample {
            name: name.into(),
            labels: labels.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect(),
            value,
        };
        let text = render(&[
            ("acme/api".into(), vec![s("open_issues", &[], 3.0), s("pipeline_duration_seconds", &[("quantile", "0.5")], 61.5)]),
            ("acme/we\"b".into(), vec![s("open_issues", &[], 0.0)]),
        ]);
        assert_eq!(text.matches("# TYPE forgust_project_open_issues gauge").count(), 1);
        assert!(text.contains("forgust_project_open_issues{project=\"acme/api\"} 3\n"), "{text}");
        assert!(text.contains("forgust_project_open_issues{project=\"acme/we\\\"b\"} 0\n"), "{text}");
        assert!(text.contains("forgust_project_pipeline_duration_seconds{project=\"acme/api\",quantile=\"0.5\"} 61.5\n"), "{text}");
        assert!(!text.contains("coverage_percent"));
        assert_eq!(render(&[]), "");
    }
}
