use chrono::{Duration, Utc};
use rusqlite::{params, OptionalExtension};
use uuid::Uuid;

use crate::error::Result;
use crate::notifications::{
    NotificationCategory, NotificationDeepLink, NotificationRecord, NotificationResolution,
    NotificationSeverity, NotificationSummary, NotificationUpsertInput,
};

use super::{from_json_enum, parse_dt, parse_uuid, to_json_enum, SymphonyStore};

const MAX_RETAINED_NOTIFICATIONS: i64 = 200;
const RETENTION_DAYS: i64 = 30;

impl SymphonyStore {
    /// Creates or updates a local notification entry keyed by `dedupe_key`.
    /// Automatically prunes stale resolved/read notifications beyond the retention budget.
    pub fn upsert_notification(
        &self,
        input: &NotificationUpsertInput,
    ) -> Result<NotificationRecord> {
        let now = Utc::now();
        let now_str = now.to_rfc3339();
        let read_at_str = if input.mark_read_immediately {
            Some(now_str.clone())
        } else {
            None
        };
        let id = Uuid::now_v7();
        let cat_str = to_json_enum(input.category)?;
        let sev_str = to_json_enum(input.severity)?;
        let deep_link_json = serde_json::to_string(&input.deep_link)?;
        let goal_id_str = input.goal_id.map(|u| u.to_string());
        let approval_id_str = input.approval_id.map(|u| u.to_string());

        let guard = self.lock()?;
        guard.execute(
            "INSERT INTO notifications (
                id, dedupe_key, category, severity, title, subtitle, body, command_preview,
                deep_link_json, goal_id, approval_id, os_tag, source_node_name,
                requires_action, resolution, created_at, updated_at, read_at, resolved_at
            ) VALUES (
                ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8,
                ?9, ?10, ?11, ?12, ?13,
                ?14, NULL, ?15, ?15, ?16, NULL
            )
            ON CONFLICT(dedupe_key) DO UPDATE SET
                category = excluded.category,
                severity = excluded.severity,
                title = excluded.title,
                subtitle = excluded.subtitle,
                body = excluded.body,
                command_preview = excluded.command_preview,
                deep_link_json = excluded.deep_link_json,
                goal_id = excluded.goal_id,
                approval_id = excluded.approval_id,
                os_tag = excluded.os_tag,
                source_node_name = excluded.source_node_name,
                requires_action = excluded.requires_action,
                resolution = NULL,
                updated_at = excluded.updated_at,
                read_at = excluded.read_at,
                resolved_at = NULL",
            params![
                id.to_string(),
                input.dedupe_key,
                cat_str,
                sev_str,
                input.title,
                input.subtitle,
                input.body,
                input.command_preview,
                deep_link_json,
                goal_id_str,
                approval_id_str,
                input.os_tag,
                input.source_node_name,
                if input.requires_action { 1i64 } else { 0i64 },
                now_str,
                read_at_str,
            ],
        )?;

        let record = guard.query_row(
            "SELECT id, dedupe_key, category, severity, title, subtitle, body, command_preview,
                    deep_link_json, goal_id, approval_id, os_tag, source_node_name,
                    requires_action, resolution, created_at, updated_at, read_at, resolved_at
             FROM notifications
             WHERE dedupe_key = ?1",
            params![input.dedupe_key],
            map_notification_row,
        )?;

        // Prune aged read/non-pending items and cap total rows.
        let cutoff = (now - Duration::days(RETENTION_DAYS)).to_rfc3339();
        let _ = guard.execute(
            "DELETE FROM notifications
             WHERE read_at IS NOT NULL
               AND (requires_action = 0 OR resolved_at IS NOT NULL)
               AND updated_at < ?1",
            params![cutoff],
        );
        let _ = guard.execute(
            "DELETE FROM notifications
             WHERE id IN (
                SELECT id FROM notifications
                WHERE (requires_action = 0 OR resolved_at IS NOT NULL)
                ORDER BY updated_at DESC
                LIMIT -1 OFFSET ?1
             )",
            params![MAX_RETAINED_NOTIFICATIONS],
        );

        Ok(record)
    }

    /// Lists local notifications ordered newest-first.
    pub fn list_notifications(&self, limit: usize) -> Result<Vec<NotificationRecord>> {
        let clamped = limit.clamp(1, MAX_RETAINED_NOTIFICATIONS as usize) as i64;
        let guard = self.lock()?;
        let mut stmt = guard.prepare(
            "SELECT id, dedupe_key, category, severity, title, subtitle, body, command_preview,
                    deep_link_json, goal_id, approval_id, os_tag, source_node_name,
                    requires_action, resolution, created_at, updated_at, read_at, resolved_at
             FROM notifications
             ORDER BY
                CASE WHEN requires_action = 1 AND resolved_at IS NULL THEN 0 ELSE 1 END ASC,
                updated_at DESC
             LIMIT ?1",
        )?;
        let rows = stmt
            .query_map(params![clamped], map_notification_row)?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Fetches a single notification by ID.
    pub fn get_notification(&self, id: Uuid) -> Result<Option<NotificationRecord>> {
        let guard = self.lock()?;
        let row = guard
            .query_row(
                "SELECT id, dedupe_key, category, severity, title, subtitle, body, command_preview,
                        deep_link_json, goal_id, approval_id, os_tag, source_node_name,
                        requires_action, resolution, created_at, updated_at, read_at, resolved_at
                 FROM notifications
                 WHERE id = ?1",
                params![id.to_string()],
                map_notification_row,
            )
            .optional()?;
        Ok(row)
    }

    /// Returns aggregate badge/inbox counts.
    pub fn notification_summary(&self) -> Result<NotificationSummary> {
        let guard = self.lock()?;
        let (total, unread, pending_actions): (i64, i64, i64) = guard.query_row(
            "SELECT
                COUNT(*),
                COALESCE(SUM(CASE WHEN read_at IS NULL THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN requires_action = 1 AND resolved_at IS NULL THEN 1 ELSE 0 END), 0)
             FROM notifications",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        Ok(NotificationSummary {
            total: total.max(0) as usize,
            unread: unread.max(0) as usize,
            pending_actions: pending_actions.max(0) as usize,
        })
    }

    /// Marks a single notification read and returns the updated record.
    pub fn mark_notification_read(&self, id: Uuid) -> Result<Option<NotificationRecord>> {
        let now_str = Utc::now().to_rfc3339();
        let guard = self.lock()?;
        guard.execute(
            "UPDATE notifications
             SET read_at = COALESCE(read_at, ?1)
             WHERE id = ?2",
            params![now_str, id.to_string()],
        )?;
        let row = guard
            .query_row(
                "SELECT id, dedupe_key, category, severity, title, subtitle, body, command_preview,
                        deep_link_json, goal_id, approval_id, os_tag, source_node_name,
                        requires_action, resolution, created_at, updated_at, read_at, resolved_at
                 FROM notifications
                 WHERE id = ?1",
                params![id.to_string()],
                map_notification_row,
            )
            .optional()?;
        Ok(row)
    }

    /// Marks all unread non-pending notifications (or all unread if `include_pending` is true) read
    /// and returns the OS notification tags that should be dismissed.
    pub fn mark_all_notifications_read(&self, include_pending: bool) -> Result<Vec<String>> {
        let now_str = Utc::now().to_rfc3339();
        let guard = self.lock()?;
        let tags: Vec<String> = {
            let mut stmt = if include_pending {
                guard.prepare("SELECT os_tag FROM notifications WHERE read_at IS NULL")?
            } else {
                guard.prepare(
                    "SELECT os_tag FROM notifications
                     WHERE read_at IS NULL AND (requires_action = 0 OR resolved_at IS NOT NULL)",
                )?
            };
            let rows = stmt
                .query_map([], |r| r.get::<_, String>(0))?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            rows
        };

        if include_pending {
            guard.execute(
                "UPDATE notifications SET read_at = COALESCE(read_at, ?1) WHERE read_at IS NULL",
                params![now_str],
            )?;
        } else {
            guard.execute(
                "UPDATE notifications
                 SET read_at = COALESCE(read_at, ?1)
                 WHERE read_at IS NULL AND (requires_action = 0 OR resolved_at IS NOT NULL)",
                params![now_str],
            )?;
        }

        Ok(tags)
    }

    /// Marks unread `agent_turn` notifications for a given goal read and returns their `os_tag`s
    /// for OS dismissal (triggered by local focus or cross-device `ReadStateUpdated`).
    pub fn mark_goal_turn_notifications_read(&self, goal_id: Uuid) -> Result<Vec<String>> {
        let now_str = Utc::now().to_rfc3339();
        let gid = goal_id.to_string();
        let guard = self.lock()?;
        let tags: Vec<String> = {
            let mut stmt = guard.prepare(
                "SELECT os_tag FROM notifications
                 WHERE goal_id = ?1 AND category = 'agent_turn' AND read_at IS NULL",
            )?;
            let rows = stmt
                .query_map(params![gid], |r| r.get::<_, String>(0))?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            rows
        };

        guard.execute(
            "UPDATE notifications
             SET read_at = COALESCE(read_at, ?1)
             WHERE goal_id = ?2 AND category = 'agent_turn' AND read_at IS NULL",
            params![now_str, gid],
        )?;

        Ok(tags)
    }

    /// Marks pending permission approval notification(s) for `approval_id` resolved and read,
    /// returning their `os_tag`s for OS dismissal across devices.
    pub fn resolve_approval_notification(
        &self,
        approval_id: Uuid,
        resolution: NotificationResolution,
    ) -> Result<Vec<String>> {
        let now_str = Utc::now().to_rfc3339();
        let aid = approval_id.to_string();
        let res_str = to_json_enum(resolution)?;
        let guard = self.lock()?;
        let tags: Vec<String> = {
            let mut stmt = guard.prepare(
                "SELECT os_tag FROM notifications
                 WHERE approval_id = ?1 AND resolved_at IS NULL",
            )?;
            let rows = stmt
                .query_map(params![aid], |r| r.get::<_, String>(0))?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            rows
        };

        guard.execute(
            "UPDATE notifications
             SET resolution = ?1,
                 resolved_at = COALESCE(resolved_at, ?2),
                 read_at = COALESCE(read_at, ?2),
                 updated_at = ?2
             WHERE approval_id = ?3 AND resolved_at IS NULL",
            params![res_str, now_str, aid],
        )?;

        Ok(tags)
    }

    /// Marks pending clarifying-question notification(s) for `goal_id` resolved and read,
    /// returning their `os_tag`s for OS dismissal across devices.
    pub fn resolve_goal_question_notifications(
        &self,
        goal_id: Uuid,
        resolution: NotificationResolution,
    ) -> Result<Vec<String>> {
        let now_str = Utc::now().to_rfc3339();
        let gid = goal_id.to_string();
        let res_str = to_json_enum(resolution)?;
        let guard = self.lock()?;
        let tags: Vec<String> = {
            let mut stmt = guard.prepare(
                "SELECT os_tag FROM notifications
                 WHERE goal_id = ?1 AND category = 'question' AND resolved_at IS NULL",
            )?;
            let rows = stmt
                .query_map(params![gid], |r| r.get::<_, String>(0))?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            rows
        };

        guard.execute(
            "UPDATE notifications
             SET resolution = ?1,
                 resolved_at = COALESCE(resolved_at, ?2),
                 read_at = COALESCE(read_at, ?2),
                 updated_at = ?2
             WHERE goal_id = ?3 AND category = 'question' AND resolved_at IS NULL",
            params![res_str, now_str, gid],
        )?;

        Ok(tags)
    }

    /// Deletes notifications that are read and no longer awaiting user action.
    pub fn clear_resolved_notifications(&self) -> Result<usize> {
        let guard = self.lock()?;
        let removed = guard.execute(
            "DELETE FROM notifications
             WHERE read_at IS NOT NULL
               AND (requires_action = 0 OR resolved_at IS NOT NULL)",
            [],
        )?;
        Ok(removed)
    }

    /// Deletes a single notification by ID, returning its `os_tag` if present.
    pub fn delete_notification(&self, id: Uuid) -> Result<Option<String>> {
        let guard = self.lock()?;
        let tag: Option<String> = guard
            .query_row(
                "SELECT os_tag FROM notifications WHERE id = ?1",
                params![id.to_string()],
                |r| r.get(0),
            )
            .optional()?;
        if tag.is_some() {
            guard.execute(
                "DELETE FROM notifications WHERE id = ?1",
                params![id.to_string()],
            )?;
        }
        Ok(tag)
    }
}

fn map_notification_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<NotificationRecord> {
    let id_str: String = row.get(0)?;
    let dedupe_key: String = row.get(1)?;
    let cat_str: String = row.get(2)?;
    let sev_str: String = row.get(3)?;
    let title: String = row.get(4)?;
    let subtitle: Option<String> = row.get(5)?;
    let body: String = row.get(6)?;
    let command_preview: Option<String> = row.get(7)?;
    let deep_link_json: String = row.get(8)?;
    let goal_id_str: Option<String> = row.get(9)?;
    let approval_id_str: Option<String> = row.get(10)?;
    let os_tag: String = row.get(11)?;
    let source_node_name: Option<String> = row.get(12)?;
    let requires_action_i: i64 = row.get(13)?;
    let resolution_str: Option<String> = row.get(14)?;
    let created_at_str: String = row.get(15)?;
    let updated_at_str: String = row.get(16)?;
    let read_at_str: Option<String> = row.get(17)?;
    let resolved_at_str: Option<String> = row.get(18)?;

    let category =
        from_json_enum::<NotificationCategory>(&cat_str).unwrap_or(NotificationCategory::MeshAlert);
    let severity =
        from_json_enum::<NotificationSeverity>(&sev_str).unwrap_or(NotificationSeverity::Info);
    let deep_link = serde_json::from_str::<NotificationDeepLink>(&deep_link_json)
        .unwrap_or(NotificationDeepLink::Inbox);
    let resolution = resolution_str
        .as_deref()
        .and_then(|s| from_json_enum::<NotificationResolution>(s).ok());

    Ok(NotificationRecord {
        id: parse_uuid(&id_str),
        dedupe_key,
        category,
        severity,
        title,
        subtitle,
        body,
        command_preview,
        deep_link,
        goal_id: goal_id_str.as_deref().map(parse_uuid),
        approval_id: approval_id_str.as_deref().map(parse_uuid),
        os_tag,
        source_node_name,
        requires_action: requires_action_i != 0,
        resolution,
        created_at: parse_dt(&created_at_str),
        updated_at: parse_dt(&updated_at_str),
        read_at: read_at_str.as_deref().map(parse_dt),
        resolved_at: resolved_at_str.as_deref().map(parse_dt),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notifications_upsert_resolve_and_cross_device_dismiss_tags() {
        let store = SymphonyStore::open_in_memory().unwrap();
        let goal_id = Uuid::now_v7();
        let approval_id = Uuid::now_v7();

        let approval = store
            .upsert_notification(&NotificationUpsertInput {
                dedupe_key: format!("approval:{approval_id}"),
                category: NotificationCategory::Approval,
                severity: NotificationSeverity::Warning,
                title: "Permission required: run_shell".into(),
                subtitle: Some("symphony".into()),
                body: "Run cargo test".into(),
                command_preview: Some("cargo test --workspace".into()),
                deep_link: NotificationDeepLink::Goal {
                    goal_id: goal_id.to_string(),
                },
                goal_id: Some(goal_id),
                approval_id: Some(approval_id),
                os_tag: format!("approval:{approval_id}"),
                source_node_name: Some("Mac Studio".into()),
                requires_action: true,
                mark_read_immediately: false,
            })
            .unwrap();

        let turn = store
            .upsert_notification(&NotificationUpsertInput {
                dedupe_key: format!("turn:{goal_id}"),
                category: NotificationCategory::AgentTurn,
                severity: NotificationSeverity::Info,
                title: "Agent finished replying".into(),
                subtitle: Some("Chat".into()),
                body: "All checks pass.".into(),
                command_preview: None,
                deep_link: NotificationDeepLink::Goal {
                    goal_id: goal_id.to_string(),
                },
                goal_id: Some(goal_id),
                approval_id: None,
                os_tag: format!("turn:{goal_id}"),
                source_node_name: None,
                requires_action: false,
                mark_read_immediately: false,
            })
            .unwrap();

        let summary = store.notification_summary().unwrap();
        assert_eq!(summary.total, 2);
        assert_eq!(summary.unread, 2);
        assert_eq!(summary.pending_actions, 1);

        // Resolving approval returns its os_tag and decrements pending_actions + unread.
        let dismissed_approval = store
            .resolve_approval_notification(approval_id, NotificationResolution::ApprovedOnce)
            .unwrap();
        assert_eq!(dismissed_approval, vec![approval.os_tag.clone()]);

        // Marking goal turns read returns the turn's os_tag.
        let dismissed_turns = store.mark_goal_turn_notifications_read(goal_id).unwrap();
        assert_eq!(dismissed_turns, vec![turn.os_tag.clone()]);

        let summary_after = store.notification_summary().unwrap();
        assert_eq!(summary_after.unread, 0);
        assert_eq!(summary_after.pending_actions, 0);

        let cleared = store.clear_resolved_notifications().unwrap();
        assert_eq!(cleared, 2);
        assert!(store.list_notifications(50).unwrap().is_empty());
    }
}
