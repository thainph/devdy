-- Pinned sessions keep a manual order instead of re-sorting by activity.
-- `pin_order` is the 1-based position inside the project's pinned group (0 when
-- unpinned); the History list sorts pinned runs by it, then everything else by
-- last activity. Existing pins keep the order they had (activity desc).
ALTER TABLE runs ADD COLUMN pin_order INTEGER NOT NULL DEFAULT 0;

UPDATE runs SET pin_order = 1 + (
    SELECT COUNT(*) FROM runs r2
    WHERE r2.pinned = 1
      AND r2.project_id IS runs.project_id
      AND (
        COALESCE(r2.last_activity_at, r2.finished_at, r2.started_at, r2.created_at)
          > COALESCE(runs.last_activity_at, runs.finished_at, runs.started_at, runs.created_at)
        OR (
          COALESCE(r2.last_activity_at, r2.finished_at, r2.started_at, r2.created_at)
            = COALESCE(runs.last_activity_at, runs.finished_at, runs.started_at, runs.created_at)
          AND r2.id > runs.id
        )
      )
)
WHERE pinned = 1;
