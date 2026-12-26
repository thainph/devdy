//! Focus board commands (docs/focus-board-spec.md §6.1, phase P1). All the
//! ranking happens here (`focus::score`); the frontend only renders.

use crate::commands::todos::{load_todos, Todo};
use crate::db::Db;
use crate::focus::score::{self, Bucket, Calibration, Reason, TodoInput, WorkHours};
use crate::focus::settings::{self as focus_settings, FocusSettings};
use chrono::{DateTime, NaiveDateTime, TimeZone};
use serde::Serialize;
use tauri::{AppHandle, State};

#[derive(Debug, Serialize)]
pub struct BoardItem {
    pub todo: Todo,
    pub bucket: Bucket,
    pub score: i64,
    pub reasons: Vec<Reason>,
    /// RFC3339, local offset.
    pub start_by: Option<String>,
    /// RFC3339, local offset.
    pub effective_due: Option<String>,
    pub effective_estimate_min: i64,
    pub estimate_missing: bool,
}

#[derive(Debug, Serialize)]
pub struct CalibrationInfo {
    /// Applied to estimates (BR-10; 1.0 until there are enough samples).
    pub factor: f64,
    pub samples: usize,
}

#[derive(Debug, Serialize)]
pub struct Board {
    /// RFC3339, local offset.
    pub now: String,
    /// Bucket display order, then rank inside each bucket (done: newest first).
    pub items: Vec<BoardItem>,
    /// "Do now" todo ids, at most 3.
    pub top: Vec<String>,
    pub calibration: CalibrationInfo,
}

pub(crate) fn to_local<Tz: TimeZone>(s: Option<&str>, tz: &Tz) -> Option<NaiveDateTime> {
    DateTime::parse_from_rfc3339(s?.trim())
        .ok()
        .map(|d| d.with_timezone(tz).naive_local())
}

pub(crate) fn to_rfc<Tz: TimeZone>(n: NaiveDateTime, tz: &Tz) -> String
where
    Tz::Offset: std::fmt::Display,
{
    tz.from_local_datetime(&n)
        .earliest()
        .map(|d| d.to_rfc3339())
        // A wall-clock time skipped by a DST jump: read it an hour later.
        .or_else(|| {
            tz.from_local_datetime(&(n + chrono::Duration::hours(1)))
                .earliest()
                .map(|d| d.to_rfc3339())
        })
        .unwrap_or_else(|| n.format("%Y-%m-%dT%H:%M:%S").to_string())
}

/// Ranked todos at one instant (pure): rows in display order (done ones
/// completed in the last 7 days only) and the "do now" ids.
pub struct Ranking {
    pub rows: Vec<(Todo, score::Ranked)>,
    pub top: Vec<String>,
    pub calibration: CalibrationInfo,
}

pub fn rank_todos<Tz: TimeZone>(
    todos: Vec<Todo>,
    now: &DateTime<Tz>,
    wh: &WorkHours,
    samples: &[(i64, i64)],
) -> Ranking {
    let tz = now.timezone();
    let now_local = now.naive_local();
    let Calibration { factor, samples: n } = score::calibration(samples);

    let mut ranked: Vec<(Todo, score::Ranked, Option<NaiveDateTime>)> = todos
        .into_iter()
        .filter_map(|t| {
            let completed = to_local(t.completed_at.as_deref(), &tz);
            if t.done && !score::done_visible(completed, now_local) {
                return None;
            }
            let input = TodoInput {
                done: t.done,
                status: t.status.clone(),
                priority: t.priority,
                estimate_min: t.estimate_min,
                due_date: t.due_date.clone(),
                due_time: t.due_time.clone(),
                created_at: to_local(Some(&t.created_at), &tz),
                snoozed_until: to_local(t.snoozed_until.as_deref(), &tz),
            };
            let r = score::rank(&input, now_local, wh, factor);
            Some((t, r, completed))
        })
        .collect();

    ranked.sort_by(|a, b| {
        a.1.bucket.cmp(&b.1.bucket).then_with(|| {
            if a.1.bucket == Bucket::Done {
                b.2.cmp(&a.2)
            } else {
                score::cmp_rank((&a.1, a.0.position), (&b.1, b.0.position))
            }
        })
    });
    let pairs: Vec<(score::Ranked, i64)> = ranked
        .iter()
        .map(|(t, r, _)| (r.clone(), t.position))
        .collect();
    let top = score::top(&pairs)
        .into_iter()
        .map(|i| ranked[i].0.id.clone())
        .collect();
    Ranking {
        rows: ranked.into_iter().map(|(t, r, _)| (t, r)).collect(),
        top,
        calibration: CalibrationInfo { factor, samples: n },
    }
}

/// The board for `todos` at `now` (pure; `samples` = `(actual, estimate)` of
/// done todos, newest first).
pub fn build_board<Tz: TimeZone>(
    todos: Vec<Todo>,
    now: DateTime<Tz>,
    wh: &WorkHours,
    samples: &[(i64, i64)],
) -> Board
where
    Tz::Offset: std::fmt::Display,
{
    let tz = now.timezone();
    let Ranking {
        rows,
        top,
        calibration,
    } = rank_todos(todos, &now, wh, samples);
    let items = rows
        .into_iter()
        .map(|(todo, r)| BoardItem {
            todo,
            bucket: r.bucket,
            score: r.score,
            reasons: r.reasons,
            start_by: r.start_by.map(|d| to_rfc(d, &tz)),
            effective_due: r.effective_due.map(|d| to_rfc(d, &tz)),
            effective_estimate_min: r.effective_estimate_min,
            estimate_missing: r.estimate_missing,
        })
        .collect();
    Board {
        now: now.to_rfc3339(),
        items,
        top,
        calibration,
    }
}

/// `(actual_min, estimate_min)` of the 20 most recently completed todos that
/// have both (BR-10).
pub async fn calibration_samples(db: &Db) -> Result<Vec<(i64, i64)>, String> {
    sqlx::query_as(
        "SELECT actual_min, estimate_min FROM todos \
         WHERE done = 1 AND actual_min > 0 AND estimate_min > 0 \
         ORDER BY completed_at DESC LIMIT 20",
    )
    .fetch_all(db)
    .await
    .map_err(|e| e.to_string())
}

/// Settings, todos and calibration samples of the board.
pub async fn board_inputs(db: &Db) -> Result<(FocusSettings, Vec<Todo>, Vec<(i64, i64)>), String> {
    Ok((
        focus_settings::load(db).await?,
        load_todos(db).await?,
        calibration_samples(db).await?,
    ))
}

#[tauri::command]
pub async fn focus_board(db: State<'_, Db>) -> Result<Board, String> {
    load_board(db.inner()).await
}

/// The board at this instant (`focus_board`).
pub async fn load_board(db: &Db) -> Result<Board, String> {
    let (settings, todos, samples) = board_inputs(db).await?;
    Ok(build_board(
        todos,
        chrono::Local::now(),
        &settings.work_hours(),
        &samples,
    ))
}

/// The todo a reminder click asked to open, once (the Focus window reads it
/// on mount in case it was created by the click).
#[tauri::command]
pub fn focus_take_open_todo() -> Option<String> {
    crate::focus::scheduler::take_pending_open()
}

#[tauri::command]
pub async fn focus_settings_get(db: State<'_, Db>) -> Result<FocusSettings, String> {
    focus_settings::load(db.inner()).await
}

/// Validate and save; returns the stored (normalised) settings.
#[tauri::command]
pub async fn focus_settings_set(
    app: AppHandle,
    db: State<'_, Db>,
    settings: FocusSettings,
) -> Result<FocusSettings, String> {
    let _sync = crate::sync_freeze::shared().await?;
    let saved = focus_settings::save(db.inner(), settings).await?;
    crate::focus::emit_todos_changed(&app);
    Ok(saved)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::FixedOffset;

    fn tz() -> FixedOffset {
        FixedOffset::east_opt(7 * 3600).unwrap()
    }

    fn todo(id: &str, pos: i64) -> Todo {
        Todo {
            id: id.into(),
            text: id.into(),
            done: false,
            position: pos,
            created_at: "2026-10-28T03:00:00Z".into(),
            project_id: None,
            due_date: None,
            due_time: None,
            priority: 2,
            estimate_min: None,
            estimate_source: None,
            status: "todo".into(),
            snoozed_until: None,
            remind_at: None,
            source_type: None,
            source_ref: None,
            source_url: None,
            started_at: None,
            completed_at: None,
            actual_min: None,
            ai_plan: None,
            ai_analyzed_at: None,
            updated_at: None,
            linked_run_count: 0,
        }
    }

    #[test]
    fn board_buckets_orders_and_formats() {
        // Wednesday 2026-10-28 11:00 +07:00.
        let now = tz().with_ymd_and_hms(2026, 10, 28, 11, 0, 0).unwrap();
        let mut overdue = todo("overdue", 3);
        overdue.due_date = Some("2026-10-27".into());
        let mut today = todo("today", 0);
        today.due_date = Some("2026-10-28".into());
        today.due_time = Some("15:00".into());
        today.estimate_min = Some(30);
        let mut done_new = todo("done_new", 1);
        done_new.done = true;
        done_new.completed_at = Some("2026-10-27T00:00:00Z".into());
        let mut done_old = todo("done_old", 2);
        done_old.done = true;
        done_old.completed_at = Some("2026-10-01T00:00:00Z".into());
        let mut done_legacy = todo("done_legacy", 4);
        done_legacy.done = true;
        let mut snoozed = todo("snoozed", 5);
        snoozed.snoozed_until = Some("2026-10-28T08:00:00Z".into()); // 15:00 local
        let plain = todo("plain", 6);

        let b = build_board(
            vec![
                plain,
                done_old,
                today,
                snoozed,
                done_legacy,
                overdue,
                done_new,
            ],
            now,
            &WorkHours::default(),
            &[],
        );
        let ids: Vec<(&str, Bucket)> = b
            .items
            .iter()
            .map(|i| (i.todo.id.as_str(), i.bucket))
            .collect();
        assert_eq!(
            ids,
            vec![
                ("overdue", Bucket::Overdue),
                ("today", Bucket::Today),
                ("plain", Bucket::NoDue),
                ("snoozed", Bucket::Snoozed),
                ("done_new", Bucket::Done),
            ]
        );
        assert_eq!(b.top, vec!["overdue", "today", "plain"]);
        assert_eq!(b.now, "2026-10-28T11:00:00+07:00");
        let today = &b.items[1];
        assert_eq!(
            today.effective_due.as_deref(),
            Some("2026-10-28T15:00:00+07:00")
        );
        assert_eq!(today.start_by.as_deref(), Some("2026-10-28T14:15:00+07:00"));
        // 240 working minutes left − 30 estimate − 15 aging (created 10:00).
        assert_eq!(today.score, 240 - 30 - 15);
        assert!(b.items[2].estimate_missing);
        assert_eq!((b.calibration.factor, b.calibration.samples), (1.0, 0));
    }

    #[test]
    fn calibration_scales_estimates() {
        let now = tz().with_ymd_and_hms(2026, 10, 28, 11, 0, 0).unwrap();
        let mut t = todo("a", 0);
        t.estimate_min = Some(60);
        let samples = [(90, 60); 6];
        let b = build_board(vec![t], now, &WorkHours::default(), &samples);
        assert_eq!((b.calibration.factor, b.calibration.samples), (1.5, 6));
        assert_eq!(b.items[0].effective_estimate_min, 90);
    }
}
