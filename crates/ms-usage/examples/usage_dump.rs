//! Dev helper: refreshes the usage engine twice and prints counts, labels and
//! timings only (never paths, messages or project names).

use std::time::{Instant, SystemTime, UNIX_EPOCH};

use ms_usage::{Availability, RefreshOptions, UsageEngine, UsagePaths};

fn main() {
    let Some(paths) = UsagePaths::resolve(|k| std::env::var_os(k)) else {
        eprintln!("HOME is not set");
        return;
    };
    let mut engine = UsageEngine::new(&paths);
    let opts = RefreshOptions {
        claude_limits_opt_in: false,
        force: false,
    };
    for pass in 1..=2 {
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        let started = Instant::now();
        let reports = engine.refresh(now_ms, &chrono::Local, opts);
        let elapsed = started.elapsed();
        println!("refresh {pass}:");
        for r in &reports {
            let kind = match r.availability {
                Availability::Ready => "Ready",
                Availability::NotFound(_) => "NotFound",
                Availability::Failed(_) => "Failed",
            };
            let limits: Vec<String> = r
                .limits
                .iter()
                .map(|w| format!("{} {:.0}%", w.label, w.used_percent))
                .collect();
            println!(
                "  {}: {kind}, today {}, 30d {}, models {}, projects {}, limits [{}]",
                r.tool.label(),
                r.summary.today.fresh(),
                r.summary.last_30_days.fresh(),
                r.summary.by_model.len(),
                r.summary.by_project.len(),
                limits.join(", ")
            );
        }
        println!("  took {elapsed:?}");
    }
}
