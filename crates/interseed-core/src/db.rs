use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};
use sqlx::{Row, SqlitePool};
use uuid::Uuid;

use crate::chunk_runner::{ChunkLedger, ChunkRecord, ChunkState, plan_chunks};
use crate::crypto::SecretBox;
use crate::error::{TransferError, TransferResult};
use crate::model::{
    ArchiveRetentionPolicy, BandwidthSchedule, EventLevel, FileTask, FileTaskState, Item,
    ItemMetadata, ItemState, NewDiscoveredItem, NewFileTask, Profile, QueueRuleActionKind,
    QueueRuleRecord, TransferEvent,
};

fn db_err(context: &str, err: sqlx::Error) -> TransferError {
    TransferError::LocalIo(format!("sqlite {context}: {err}"))
}

fn parse_dt(raw: &str, field: &str) -> TransferResult<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(raw)
        .map(|dt| dt.with_timezone(&Utc))
        .map_err(|e| TransferError::Protocol(format!("invalid RFC3339 timestamp in {field}: {e}")))
}

fn parse_opt_dt(raw: Option<String>, field: &str) -> TransferResult<Option<DateTime<Utc>>> {
    raw.map(|s| parse_dt(&s, field)).transpose()
}

/// Persistent SQLite store for profiles, rules, items, file tasks, chunks,
/// bandwidth schedules, and audit events.
#[derive(Clone)]
pub struct Store {
    pool: SqlitePool,
    secret: Option<Arc<SecretBox>>,
}

impl Store {
    /// Open or create a file-backed SQLite database with WAL mode, foreign keys,
    /// and automatic migrations.
    pub async fn open(path: &Path, secret: Option<Arc<SecretBox>>) -> TransferResult<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| {
                TransferError::LocalIo(format!(
                    "failed to create sqlite directory {}: {e}",
                    parent.display()
                ))
            })?;
        }

        let options = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Normal)
            .foreign_keys(true)
            .busy_timeout(Duration::from_secs(5));

        let pool = SqlitePoolOptions::new()
            .max_connections(8)
            .connect_with(options)
            .await
            .map_err(|e| db_err("open", e))?;

        let store = Self { pool, secret };
        store.migrate().await?;
        Ok(store)
    }

    /// Open an in-memory SQLite database (ideal for unit and integration tests).
    pub async fn open_in_memory(secret: Option<Arc<SecretBox>>) -> TransferResult<Self> {
        let options = SqliteConnectOptions::from_str("sqlite::memory:")
            .map_err(|e| db_err("memory connect options", e))?
            .foreign_keys(true)
            .busy_timeout(Duration::from_secs(5));

        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await
            .map_err(|e| db_err("open_in_memory", e))?;

        let store = Self { pool, secret };
        store.migrate().await?;
        Ok(store)
    }

    async fn migrate(&self) -> TransferResult<()> {
        sqlx::migrate!("./migrations")
            .run(&self.pool)
            .await
            .map_err(|e| TransferError::LocalIo(format!("sqlite migration failed: {e}")))
    }

    /// Access the underlying `sqlx::SqlitePool`.
    pub fn pool(&self) -> &SqlitePool {
        &self.pool
    }

    fn seal(&self, plaintext: &str) -> TransferResult<String> {
        match &self.secret {
            Some(secret) => secret.encrypt_str(plaintext),
            None => Ok(plaintext.to_string()),
        }
    }

    fn unseal(&self, stored: &str) -> TransferResult<String> {
        if SecretBox::is_encrypted(stored) {
            let secret = self.secret.as_ref().ok_or_else(|| {
                TransferError::AuthFailed(
                    "encrypted credential found in SQLite but no SecretBox key is configured"
                        .into(),
                )
            })?;
            secret.decrypt_str(stored)
        } else {
            Ok(stored.to_string())
        }
    }

    // -------------------------------------------------------------------------
    // Startup recovery
    // -------------------------------------------------------------------------

    /// Reset all `in_flight` chunks across every file task back to `pending`
    /// (called on daemon startup for crash / VPN-drop resume).
    pub async fn reset_all_in_flight_chunks(&self) -> TransferResult<u64> {
        let res = sqlx::query("UPDATE chunks SET state = 'pending' WHERE state = 'in_flight'")
            .execute(&self.pool)
            .await
            .map_err(|e| db_err("reset_all_in_flight_chunks", e))?;
        Ok(res.rows_affected())
    }

    /// Reset any items left in an active mid-flight state (`downloading`, `verifying`,
    /// `extracting`, `committing`) back to `queued` on daemon startup so the scheduler
    /// resumes them cleanly from the persisted chunk ledger.
    pub async fn reset_in_flight_items_on_startup(&self) -> TransferResult<u64> {
        let now = Utc::now().to_rfc3339();
        let res = sqlx::query(
            r#"
            UPDATE items
            SET state = 'queued', updated_at = ?
            WHERE state IN ('downloading', 'verifying', 'extracting', 'committing')
            "#,
        )
        .bind(now)
        .execute(&self.pool)
        .await
        .map_err(|e| db_err("reset_in_flight_items_on_startup", e))?;
        Ok(res.rows_affected())
    }

    /// Open or initialize a [`SqliteChunkLedger`] for a specific `file_task_id`.
    pub async fn chunk_ledger(
        &self,
        file_task_id: impl Into<String>,
        total_size: u64,
        chunk_size: u64,
    ) -> TransferResult<SqliteChunkLedger> {
        SqliteChunkLedger::open_or_create(self.pool.clone(), file_task_id, total_size, chunk_size)
            .await
    }

    // -------------------------------------------------------------------------
    // Profiles
    // -------------------------------------------------------------------------

    pub async fn create_profile(&self, profile: &Profile) -> TransferResult<()> {
        let source_stored = self.seal(&profile.source_config_json)?;
        let transport_stored = self.seal(&profile.transport_config_json)?;
        let verifier_stored = self.seal(&profile.verifier_config_json)?;
        let excludes_json = serde_json::to_string(&profile.file_excludes)
            .map_err(|e| TransferError::Protocol(format!("serialize file_excludes: {e}")))?;

        sqlx::query(
            r#"
            INSERT INTO profiles (
                id, name, enabled, source_config_json, transport_config_json, verifier_config_json,
                staging_dir, destination_dir, archive_policy, auto_extract, file_excludes_json,
                max_streams_per_file, chunk_size_bytes, min_free_space_bytes, created_at, updated_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            "#,
        )
        .bind(&profile.id)
        .bind(&profile.name)
        .bind(i64::from(profile.enabled))
        .bind(source_stored)
        .bind(transport_stored)
        .bind(verifier_stored)
        .bind(profile.staging_dir.to_string_lossy().as_ref())
        .bind(profile.destination_dir.to_string_lossy().as_ref())
        .bind(profile.archive_policy.as_str())
        .bind(i64::from(profile.auto_extract))
        .bind(excludes_json)
        .bind(profile.max_streams_per_file.map(i64::from))
        .bind(profile.chunk_size_bytes.map(|v| v as i64))
        .bind(profile.min_free_space_bytes as i64)
        .bind(profile.created_at.to_rfc3339())
        .bind(profile.updated_at.to_rfc3339())
        .execute(&self.pool)
        .await
        .map_err(|e| db_err("create_profile", e))?;
        Ok(())
    }

    pub async fn get_profile(&self, id: &str) -> TransferResult<Option<Profile>> {
        let row = sqlx::query("SELECT * FROM profiles WHERE id = ?")
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| db_err("get_profile", e))?;

        row.map(|r| self.row_to_profile(&r)).transpose()
    }

    pub async fn list_profiles(&self) -> TransferResult<Vec<Profile>> {
        let rows = sqlx::query("SELECT * FROM profiles ORDER BY name ASC")
            .fetch_all(&self.pool)
            .await
            .map_err(|e| db_err("list_profiles", e))?;

        rows.iter().map(|r| self.row_to_profile(r)).collect()
    }

    pub async fn update_profile(&self, profile: &Profile) -> TransferResult<bool> {
        let source_stored = self.seal(&profile.source_config_json)?;
        let transport_stored = self.seal(&profile.transport_config_json)?;
        let verifier_stored = self.seal(&profile.verifier_config_json)?;
        let excludes_json = serde_json::to_string(&profile.file_excludes)
            .map_err(|e| TransferError::Protocol(format!("serialize file_excludes: {e}")))?;

        let res = sqlx::query(
            r#"
            UPDATE profiles SET
                name = ?,
                enabled = ?,
                source_config_json = ?,
                transport_config_json = ?,
                verifier_config_json = ?,
                staging_dir = ?,
                destination_dir = ?,
                archive_policy = ?,
                auto_extract = ?,
                file_excludes_json = ?,
                max_streams_per_file = ?,
                chunk_size_bytes = ?,
                min_free_space_bytes = ?,
                updated_at = ?
            WHERE id = ?
            "#,
        )
        .bind(&profile.name)
        .bind(i64::from(profile.enabled))
        .bind(source_stored)
        .bind(transport_stored)
        .bind(verifier_stored)
        .bind(profile.staging_dir.to_string_lossy().as_ref())
        .bind(profile.destination_dir.to_string_lossy().as_ref())
        .bind(profile.archive_policy.as_str())
        .bind(i64::from(profile.auto_extract))
        .bind(excludes_json)
        .bind(profile.max_streams_per_file.map(i64::from))
        .bind(profile.chunk_size_bytes.map(|v| v as i64))
        .bind(profile.min_free_space_bytes as i64)
        .bind(profile.updated_at.to_rfc3339())
        .bind(&profile.id)
        .execute(&self.pool)
        .await
        .map_err(|e| db_err("update_profile", e))?;
        Ok(res.rows_affected() > 0)
    }

    pub async fn delete_profile(&self, id: &str) -> TransferResult<bool> {
        let res = sqlx::query("DELETE FROM profiles WHERE id = ?")
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(|e| db_err("delete_profile", e))?;
        Ok(res.rows_affected() > 0)
    }

    /// Delete unacted (`discovered` or `ignored`) items for a profile — e.g. when
    /// a profile's watched `remote_root` or discovery source changes — while
    /// preserving all queued, active, paused, failed, and committed items.
    pub async fn prune_unacted_items_for_profile(&self, profile_id: &str) -> TransferResult<u64> {
        let res = sqlx::query(
            "DELETE FROM items WHERE profile_id = ? AND state IN ('discovered', 'ignored')",
        )
        .bind(profile_id)
        .execute(&self.pool)
        .await
        .map_err(|e| db_err("prune_unacted_items_for_profile", e))?;
        Ok(res.rows_affected())
    }

    fn row_to_profile(&self, row: &sqlx::sqlite::SqliteRow) -> TransferResult<Profile> {
        let source_raw: String = row.get("source_config_json");
        let transport_raw: String = row.get("transport_config_json");
        let verifier_raw: String = row.get("verifier_config_json");
        let excludes_raw: String = row.get("file_excludes_json");
        let archive_raw: String = row.get("archive_policy");
        let created_raw: String = row.get("created_at");
        let updated_raw: String = row.get("updated_at");

        let file_excludes: Vec<String> = serde_json::from_str(&excludes_raw)
            .map_err(|e| TransferError::Protocol(format!("parse file_excludes_json: {e}")))?;

        Ok(Profile {
            id: row.get("id"),
            name: row.get("name"),
            enabled: row.get::<i64, _>("enabled") != 0,
            source_config_json: self.unseal(&source_raw)?,
            transport_config_json: self.unseal(&transport_raw)?,
            verifier_config_json: self.unseal(&verifier_raw)?,
            staging_dir: PathBuf::from(row.get::<String, _>("staging_dir")),
            destination_dir: PathBuf::from(row.get::<String, _>("destination_dir")),
            archive_policy: ArchiveRetentionPolicy::parse(&archive_raw)?,
            auto_extract: row.get::<i64, _>("auto_extract") != 0,
            file_excludes,
            max_streams_per_file: row
                .get::<Option<i64>, _>("max_streams_per_file")
                .map(|v| v as u32),
            chunk_size_bytes: row
                .get::<Option<i64>, _>("chunk_size_bytes")
                .map(|v| v as u64),
            min_free_space_bytes: row.get::<i64, _>("min_free_space_bytes") as u64,
            created_at: parse_dt(&created_raw, "profiles.created_at")?,
            updated_at: parse_dt(&updated_raw, "profiles.updated_at")?,
        })
    }

    // -------------------------------------------------------------------------
    // Queue Rules
    // -------------------------------------------------------------------------

    pub async fn upsert_queue_rule(&self, rule: &QueueRuleRecord) -> TransferResult<()> {
        sqlx::query(
            r#"
            INSERT INTO queue_rules (
                id, profile_id, position, name, matchers_json, action, priority,
                destination_override, auto_extract, enabled, created_at, updated_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            ON CONFLICT(id) DO UPDATE SET
                position = excluded.position,
                name = excluded.name,
                matchers_json = excluded.matchers_json,
                action = excluded.action,
                priority = excluded.priority,
                destination_override = excluded.destination_override,
                auto_extract = excluded.auto_extract,
                enabled = excluded.enabled,
                updated_at = excluded.updated_at
            "#,
        )
        .bind(&rule.id)
        .bind(&rule.profile_id)
        .bind(rule.position)
        .bind(&rule.name)
        .bind(&rule.matchers_json)
        .bind(rule.action.as_str())
        .bind(rule.priority)
        .bind(
            rule.destination_override
                .as_ref()
                .map(|p| p.to_string_lossy().into_owned()),
        )
        .bind(rule.auto_extract.map(i64::from))
        .bind(i64::from(rule.enabled))
        .bind(rule.created_at.to_rfc3339())
        .bind(rule.updated_at.to_rfc3339())
        .execute(&self.pool)
        .await
        .map_err(|e| db_err("upsert_queue_rule", e))?;
        Ok(())
    }

    pub async fn list_queue_rules(&self, profile_id: &str) -> TransferResult<Vec<QueueRuleRecord>> {
        let rows = sqlx::query(
            "SELECT * FROM queue_rules WHERE profile_id = ? ORDER BY position ASC, id ASC",
        )
        .bind(profile_id)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| db_err("list_queue_rules", e))?;

        rows.iter()
            .map(|row| {
                let action_raw: String = row.get("action");
                let created_raw: String = row.get("created_at");
                let updated_raw: String = row.get("updated_at");
                Ok(QueueRuleRecord {
                    id: row.get("id"),
                    profile_id: row.get("profile_id"),
                    position: row.get("position"),
                    name: row.get("name"),
                    matchers_json: row.get("matchers_json"),
                    action: QueueRuleActionKind::parse(&action_raw)?,
                    priority: row.get("priority"),
                    destination_override: row
                        .get::<Option<String>, _>("destination_override")
                        .map(PathBuf::from),
                    auto_extract: row.get::<Option<i64>, _>("auto_extract").map(|v| v != 0),
                    enabled: row.get::<i64, _>("enabled") != 0,
                    created_at: parse_dt(&created_raw, "queue_rules.created_at")?,
                    updated_at: parse_dt(&updated_raw, "queue_rules.updated_at")?,
                })
            })
            .collect()
    }

    pub async fn get_queue_rule(&self, id: &str) -> TransferResult<Option<QueueRuleRecord>> {
        let row = sqlx::query("SELECT * FROM queue_rules WHERE id = ?")
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| db_err("get_queue_rule", e))?;

        row.map(|r| {
            let action_raw: String = r.get("action");
            let created_raw: String = r.get("created_at");
            let updated_raw: String = r.get("updated_at");
            Ok(QueueRuleRecord {
                id: r.get("id"),
                profile_id: r.get("profile_id"),
                position: r.get("position"),
                name: r.get("name"),
                matchers_json: r.get("matchers_json"),
                action: QueueRuleActionKind::parse(&action_raw)?,
                priority: r.get("priority"),
                destination_override: r
                    .get::<Option<String>, _>("destination_override")
                    .map(PathBuf::from),
                auto_extract: r.get::<Option<i64>, _>("auto_extract").map(|v| v != 0),
                enabled: r.get::<i64, _>("enabled") != 0,
                created_at: parse_dt(&created_raw, "queue_rules.created_at")?,
                updated_at: parse_dt(&updated_raw, "queue_rules.updated_at")?,
            })
        })
        .transpose()
    }

    pub async fn delete_queue_rule(&self, id: &str) -> TransferResult<bool> {
        let res = sqlx::query("DELETE FROM queue_rules WHERE id = ?")
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(|e| db_err("delete_queue_rule", e))?;
        Ok(res.rows_affected() > 0)
    }

    // -------------------------------------------------------------------------
    // Items (Idempotent Discovery + State Machine)
    // -------------------------------------------------------------------------

    /// Idempotently upsert a discovered item keyed by `(profile_id, external_id)`.
    ///
    /// If the item already exists (including `Committed` or `Ignored`), its state
    /// is preserved—preventing re-downloads after `*arr` moves/deletes local files.
    /// Returns `(item, inserted_new)`.
    pub async fn upsert_discovered_item(
        &self,
        new_item: &NewDiscoveredItem,
    ) -> TransferResult<(Item, bool)> {
        if let Some(existing) = self
            .get_item_by_external_id(&new_item.profile_id, &new_item.external_id)
            .await?
        {
            return Ok((existing, false));
        }

        let now = Utc::now();
        let id = Uuid::new_v4().to_string();
        let metadata_json = serde_json::to_string(&new_item.metadata)
            .map_err(|e| TransferError::Protocol(format!("serialize metadata: {e}")))?;

        sqlx::query(
            r#"
            INSERT INTO items (
                id, profile_id, external_id, name, remote_root, state, priority,
                total_size, bytes_downloaded, destination_override, auto_extract_override,
                error_message, metadata_json, discovered_at, queued_at, committed_at, updated_at
            ) VALUES (?, ?, ?, ?, ?, ?, 0, ?, 0, NULL, NULL, NULL, ?, ?, NULL, NULL, ?)
            "#,
        )
        .bind(&id)
        .bind(&new_item.profile_id)
        .bind(&new_item.external_id)
        .bind(&new_item.name)
        .bind(&new_item.remote_root)
        .bind(ItemState::Discovered.as_str())
        .bind(new_item.total_size as i64)
        .bind(metadata_json)
        .bind(now.to_rfc3339())
        .bind(now.to_rfc3339())
        .execute(&self.pool)
        .await
        .map_err(|e| db_err("upsert_discovered_item", e))?;

        let item = self
            .get_item(&id)
            .await?
            .ok_or_else(|| TransferError::LocalIo("inserted item missing".into()))?;
        Ok((item, true))
    }

    pub async fn get_item(&self, id: &str) -> TransferResult<Option<Item>> {
        let row = sqlx::query("SELECT * FROM items WHERE id = ?")
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| db_err("get_item", e))?;

        row.map(|r| Self::row_to_item(&r)).transpose()
    }

    pub async fn get_item_by_external_id(
        &self,
        profile_id: &str,
        external_id: &str,
    ) -> TransferResult<Option<Item>> {
        let row = sqlx::query("SELECT * FROM items WHERE profile_id = ? AND external_id = ?")
            .bind(profile_id)
            .bind(external_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| db_err("get_item_by_external_id", e))?;

        row.map(|r| Self::row_to_item(&r)).transpose()
    }

    pub async fn list_items(
        &self,
        profile_id: Option<&str>,
        state: Option<ItemState>,
    ) -> TransferResult<Vec<Item>> {
        let rows = match (profile_id, state) {
            (Some(pid), Some(st)) => {
                sqlx::query(
                    "SELECT * FROM items WHERE profile_id = ? AND state = ? ORDER BY priority DESC, discovered_at ASC",
                )
                .bind(pid)
                .bind(st.as_str())
                .fetch_all(&self.pool)
                .await
            }
            (Some(pid), None) => {
                sqlx::query(
                    "SELECT * FROM items WHERE profile_id = ? ORDER BY priority DESC, discovered_at ASC",
                )
                .bind(pid)
                .fetch_all(&self.pool)
                .await
            }
            (None, Some(st)) => {
                sqlx::query(
                    "SELECT * FROM items WHERE state = ? ORDER BY priority DESC, discovered_at ASC",
                )
                .bind(st.as_str())
                .fetch_all(&self.pool)
                .await
            }
            (None, None) => {
                sqlx::query("SELECT * FROM items ORDER BY priority DESC, discovered_at ASC")
                    .fetch_all(&self.pool)
                    .await
            }
        }
        .map_err(|e| db_err("list_items", e))?;

        rows.iter().map(Self::row_to_item).collect()
    }

    /// Transition an item to `next_state` after validating the state machine edge,
    /// updating lifecycle timestamps and recording an audit event.
    pub async fn transition_item_state(
        &self,
        item_id: &str,
        next_state: ItemState,
        error_message: Option<&str>,
    ) -> TransferResult<Item> {
        let current = self
            .get_item(item_id)
            .await?
            .ok_or_else(|| TransferError::NotFound(format!("item {item_id}")))?;
        current.state.validate_transition(next_state)?;

        let now = Utc::now();
        let queued_at = if next_state == ItemState::Queued && current.queued_at.is_none() {
            Some(now.to_rfc3339())
        } else {
            current.queued_at.map(|dt| dt.to_rfc3339())
        };
        let committed_at = if next_state == ItemState::Committed {
            Some(now.to_rfc3339())
        } else {
            current.committed_at.map(|dt| dt.to_rfc3339())
        };
        let err_to_store = if next_state == ItemState::Failed {
            error_message.map(ToOwned::to_owned)
        } else {
            None
        };

        sqlx::query(
            r#"
            UPDATE items
            SET state = ?, error_message = ?, queued_at = ?, committed_at = ?, updated_at = ?
            WHERE id = ?
            "#,
        )
        .bind(next_state.as_str())
        .bind(&err_to_store)
        .bind(queued_at)
        .bind(committed_at)
        .bind(now.to_rfc3339())
        .bind(item_id)
        .execute(&self.pool)
        .await
        .map_err(|e| db_err("transition_item_state", e))?;

        let level = if next_state == ItemState::Failed {
            EventLevel::Error
        } else {
            EventLevel::Info
        };
        let msg = match error_message {
            Some(e) => format!(
                "state {} -> {}: {e}",
                current.state.as_str(),
                next_state.as_str()
            ),
            None => format!(
                "state {} -> {}",
                current.state.as_str(),
                next_state.as_str()
            ),
        };
        self.record_event(
            Some(&current.profile_id),
            Some(item_id),
            None,
            level,
            "item_state_changed",
            &msg,
            None,
        )
        .await?;

        self.get_item(item_id)
            .await?
            .ok_or_else(|| TransferError::LocalIo("updated item missing".into()))
    }

    /// Apply queue-rule routing overrides (priority, destination_override, auto_extract_override).
    pub async fn update_item_queue_options(
        &self,
        item_id: &str,
        priority: i32,
        destination_override: Option<&Path>,
        auto_extract_override: Option<bool>,
    ) -> TransferResult<()> {
        let now = Utc::now().to_rfc3339();
        sqlx::query(
            r#"
            UPDATE items
            SET priority = ?, destination_override = ?, auto_extract_override = ?, updated_at = ?
            WHERE id = ?
            "#,
        )
        .bind(priority)
        .bind(destination_override.map(|p| p.to_string_lossy().into_owned()))
        .bind(auto_extract_override.map(i64::from))
        .bind(now)
        .bind(item_id)
        .execute(&self.pool)
        .await
        .map_err(|e| db_err("update_item_queue_options", e))?;
        Ok(())
    }

    /// Update an item's scheduling priority.
    pub async fn update_item_priority(&self, item_id: &str, priority: i32) -> TransferResult<()> {
        sqlx::query("UPDATE items SET priority = ?, updated_at = ? WHERE id = ?")
            .bind(priority)
            .bind(Utc::now().to_rfc3339())
            .bind(item_id)
            .execute(&self.pool)
            .await
            .map_err(|e| db_err("update_item_priority", e))?;
        Ok(())
    }

    /// Update an item's cumulative downloaded byte count.
    pub async fn update_item_progress(
        &self,
        item_id: &str,
        bytes_downloaded: u64,
    ) -> TransferResult<()> {
        sqlx::query("UPDATE items SET bytes_downloaded = ?, updated_at = ? WHERE id = ?")
            .bind(bytes_downloaded as i64)
            .bind(Utc::now().to_rfc3339())
            .bind(item_id)
            .execute(&self.pool)
            .await
            .map_err(|e| db_err("update_item_progress", e))?;
        Ok(())
    }

    /// Force Re-sync an item (including `Committed` or `Failed`): clears existing
    /// file tasks & chunks, resets progress, and transitions back to `Queued`.
    pub async fn force_resync_item(&self, item_id: &str) -> TransferResult<Item> {
        let current = self
            .get_item(item_id)
            .await?
            .ok_or_else(|| TransferError::NotFound(format!("item {item_id}")))?;
        let now = Utc::now().to_rfc3339();

        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|e| db_err("force_resync begin", e))?;

        sqlx::query("DELETE FROM file_tasks WHERE item_id = ?")
            .bind(item_id)
            .execute(&mut *tx)
            .await
            .map_err(|e| db_err("force_resync delete file_tasks", e))?;

        sqlx::query(
            r#"
            UPDATE items
            SET state = 'queued', bytes_downloaded = 0, error_message = NULL,
                queued_at = ?, committed_at = NULL, updated_at = ?
            WHERE id = ?
            "#,
        )
        .bind(&now)
        .bind(&now)
        .bind(item_id)
        .execute(&mut *tx)
        .await
        .map_err(|e| db_err("force_resync update item", e))?;

        tx.commit()
            .await
            .map_err(|e| db_err("force_resync commit", e))?;

        self.record_event(
            Some(&current.profile_id),
            Some(item_id),
            None,
            EventLevel::Info,
            "item_force_resync",
            "item reset for force re-sync",
            None,
        )
        .await?;

        self.get_item(item_id)
            .await?
            .ok_or_else(|| TransferError::LocalIo("resynced item missing".into()))
    }

    fn row_to_item(row: &sqlx::sqlite::SqliteRow) -> TransferResult<Item> {
        let state_raw: String = row.get("state");
        let meta_raw: String = row.get("metadata_json");
        let discovered_raw: String = row.get("discovered_at");
        let updated_raw: String = row.get("updated_at");

        let metadata: ItemMetadata = serde_json::from_str(&meta_raw)
            .map_err(|e| TransferError::Protocol(format!("parse item metadata_json: {e}")))?;

        Ok(Item {
            id: row.get("id"),
            profile_id: row.get("profile_id"),
            external_id: row.get("external_id"),
            name: row.get("name"),
            remote_root: row.get("remote_root"),
            state: ItemState::parse(&state_raw)?,
            priority: row.get("priority"),
            total_size: row.get::<i64, _>("total_size") as u64,
            bytes_downloaded: row.get::<i64, _>("bytes_downloaded") as u64,
            destination_override: row
                .get::<Option<String>, _>("destination_override")
                .map(PathBuf::from),
            auto_extract_override: row
                .get::<Option<i64>, _>("auto_extract_override")
                .map(|v| v != 0),
            error_message: row.get("error_message"),
            metadata,
            discovered_at: parse_dt(&discovered_raw, "items.discovered_at")?,
            queued_at: parse_opt_dt(row.get("queued_at"), "items.queued_at")?,
            committed_at: parse_opt_dt(row.get("committed_at"), "items.committed_at")?,
            updated_at: parse_dt(&updated_raw, "items.updated_at")?,
        })
    }

    // -------------------------------------------------------------------------
    // FileTasks
    // -------------------------------------------------------------------------

    /// Insert file tasks for an item (idempotent on `(item_id, relative_path)`).
    pub async fn create_file_tasks(
        &self,
        item_id: &str,
        tasks: &[NewFileTask],
    ) -> TransferResult<Vec<FileTask>> {
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|e| db_err("create_file_tasks begin", e))?;

        for task in tasks {
            let id = Uuid::new_v4().to_string();
            sqlx::query(
                r#"
                INSERT OR IGNORE INTO file_tasks (
                    id, item_id, relative_path, remote_path, size,
                    remote_mtime, remote_etag, chunk_size, state
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, 'pending')
                "#,
            )
            .bind(id)
            .bind(item_id)
            .bind(&task.relative_path)
            .bind(&task.remote_path)
            .bind(task.size as i64)
            .bind(task.remote_mtime.map(|dt| dt.to_rfc3339()))
            .bind(&task.remote_etag)
            .bind(task.chunk_size as i64)
            .execute(&mut *tx)
            .await
            .map_err(|e| db_err("insert file_task", e))?;
        }

        tx.commit()
            .await
            .map_err(|e| db_err("create_file_tasks commit", e))?;

        self.list_file_tasks(item_id).await
    }

    pub async fn list_file_tasks(&self, item_id: &str) -> TransferResult<Vec<FileTask>> {
        let rows =
            sqlx::query("SELECT * FROM file_tasks WHERE item_id = ? ORDER BY relative_path ASC")
                .bind(item_id)
                .fetch_all(&self.pool)
                .await
                .map_err(|e| db_err("list_file_tasks", e))?;

        rows.iter().map(Self::row_to_file_task).collect()
    }

    /// List all chunk records for a given `file_task_id` ordered by `chunk_index`.
    pub async fn list_chunks(&self, file_task_id: &str) -> TransferResult<Vec<ChunkRecord>> {
        let rows = sqlx::query(
            r#"
            SELECT chunk_index, offset, length, state, attempts, last_error
            FROM chunks
            WHERE file_task_id = ?
            ORDER BY chunk_index ASC
            "#,
        )
        .bind(file_task_id)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| db_err("list_chunks", e))?;

        rows.iter()
            .map(|r| {
                let state_raw: String = r.get("state");
                Ok(ChunkRecord {
                    index: r.get::<i64, _>("chunk_index") as u32,
                    offset: r.get::<i64, _>("offset") as u64,
                    length: r.get::<i64, _>("length") as u64,
                    state: ChunkState::parse(&state_raw)?,
                    attempts: r.get::<i64, _>("attempts") as u32,
                    last_error: r.get("last_error"),
                })
            })
            .collect()
    }

    pub async fn update_file_task_state(
        &self,
        file_task_id: &str,
        state: FileTaskState,
        error_message: Option<&str>,
    ) -> TransferResult<()> {
        let verified_at = if state == FileTaskState::Verified {
            Some(Utc::now().to_rfc3339())
        } else {
            None
        };
        sqlx::query(
            r#"
            UPDATE file_tasks
            SET state = ?, error_message = ?, verified_at = COALESCE(?, verified_at)
            WHERE id = ?
            "#,
        )
        .bind(state.as_str())
        .bind(error_message)
        .bind(verified_at)
        .bind(file_task_id)
        .execute(&self.pool)
        .await
        .map_err(|e| db_err("update_file_task_state", e))?;
        Ok(())
    }

    pub async fn set_file_task_hashes(
        &self,
        file_task_id: &str,
        algorithm: &str,
        local_hash: Option<&str>,
        remote_hash: Option<&str>,
    ) -> TransferResult<()> {
        sqlx::query(
            r#"
            UPDATE file_tasks
            SET hash_algorithm = ?, local_hash = ?, remote_hash = ?
            WHERE id = ?
            "#,
        )
        .bind(algorithm)
        .bind(local_hash)
        .bind(remote_hash)
        .bind(file_task_id)
        .execute(&self.pool)
        .await
        .map_err(|e| db_err("set_file_task_hashes", e))?;
        Ok(())
    }

    /// Clear chunk rows for a file task and reset it to `pending` (used on hash mismatch retry).
    pub async fn reset_file_task_for_retry(&self, file_task_id: &str) -> TransferResult<u32> {
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|e| db_err("reset_file_task_for_retry begin", e))?;

        sqlx::query("DELETE FROM chunks WHERE file_task_id = ?")
            .bind(file_task_id)
            .execute(&mut *tx)
            .await
            .map_err(|e| db_err("delete chunks", e))?;

        sqlx::query(
            r#"
            UPDATE file_tasks
            SET state = 'pending', verify_attempts = verify_attempts + 1,
                local_hash = NULL, remote_hash = NULL, verified_at = NULL
            WHERE id = ?
            "#,
        )
        .bind(file_task_id)
        .execute(&mut *tx)
        .await
        .map_err(|e| db_err("reset file_task", e))?;

        let row = sqlx::query("SELECT verify_attempts FROM file_tasks WHERE id = ?")
            .bind(file_task_id)
            .fetch_one(&mut *tx)
            .await
            .map_err(|e| db_err("fetch verify_attempts", e))?;

        tx.commit()
            .await
            .map_err(|e| db_err("reset_file_task_for_retry commit", e))?;

        Ok(row.get::<i64, _>("verify_attempts") as u32)
    }

    fn row_to_file_task(row: &sqlx::sqlite::SqliteRow) -> TransferResult<FileTask> {
        let state_raw: String = row.get("state");
        Ok(FileTask {
            id: row.get("id"),
            item_id: row.get("item_id"),
            relative_path: row.get("relative_path"),
            remote_path: row.get("remote_path"),
            size: row.get::<i64, _>("size") as u64,
            remote_mtime: parse_opt_dt(row.get("remote_mtime"), "file_tasks.remote_mtime")?,
            remote_etag: row.get("remote_etag"),
            chunk_size: row.get::<i64, _>("chunk_size") as u64,
            state: FileTaskState::parse(&state_raw)?,
            local_hash: row.get("local_hash"),
            remote_hash: row.get("remote_hash"),
            hash_algorithm: row.get("hash_algorithm"),
            verify_attempts: row.get::<i64, _>("verify_attempts") as u32,
            error_message: row.get("error_message"),
            verified_at: parse_opt_dt(row.get("verified_at"), "file_tasks.verified_at")?,
        })
    }

    // -------------------------------------------------------------------------
    // Bandwidth Schedules
    // -------------------------------------------------------------------------

    pub async fn upsert_bandwidth_schedule(
        &self,
        schedule: &BandwidthSchedule,
    ) -> TransferResult<()> {
        sqlx::query(
            r#"
            INSERT INTO bandwidth_schedules (
                id, name, days_of_week_mask, start_minute, end_minute, max_bytes_per_sec, enabled
            ) VALUES (?, ?, ?, ?, ?, ?, ?)
            ON CONFLICT(id) DO UPDATE SET
                name = excluded.name,
                days_of_week_mask = excluded.days_of_week_mask,
                start_minute = excluded.start_minute,
                end_minute = excluded.end_minute,
                max_bytes_per_sec = excluded.max_bytes_per_sec,
                enabled = excluded.enabled
            "#,
        )
        .bind(&schedule.id)
        .bind(&schedule.name)
        .bind(i64::from(schedule.days_of_week_mask))
        .bind(i64::from(schedule.start_minute))
        .bind(i64::from(schedule.end_minute))
        .bind(schedule.max_bytes_per_sec as i64)
        .bind(i64::from(schedule.enabled))
        .execute(&self.pool)
        .await
        .map_err(|e| db_err("upsert_bandwidth_schedule", e))?;
        Ok(())
    }

    pub async fn list_bandwidth_schedules(&self) -> TransferResult<Vec<BandwidthSchedule>> {
        let rows = sqlx::query("SELECT * FROM bandwidth_schedules ORDER BY name ASC")
            .fetch_all(&self.pool)
            .await
            .map_err(|e| db_err("list_bandwidth_schedules", e))?;

        Ok(rows
            .iter()
            .map(|r| BandwidthSchedule {
                id: r.get("id"),
                name: r.get("name"),
                days_of_week_mask: r.get::<i64, _>("days_of_week_mask") as u8,
                start_minute: r.get::<i64, _>("start_minute") as u16,
                end_minute: r.get::<i64, _>("end_minute") as u16,
                max_bytes_per_sec: r.get::<i64, _>("max_bytes_per_sec") as u64,
                enabled: r.get::<i64, _>("enabled") != 0,
            })
            .collect())
    }

    pub async fn delete_bandwidth_schedule(&self, id: &str) -> TransferResult<bool> {
        let res = sqlx::query("DELETE FROM bandwidth_schedules WHERE id = ?")
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(|e| db_err("delete_bandwidth_schedule", e))?;
        Ok(res.rows_affected() > 0)
    }

    // -------------------------------------------------------------------------
    // Global App Settings (Key-Value JSON, optional at-rest encryption)
    // -------------------------------------------------------------------------

    pub async fn get_setting(&self, key: &str) -> TransferResult<Option<String>> {
        let raw: Option<String> =
            sqlx::query_scalar("SELECT value_json FROM app_settings WHERE key = ?")
                .bind(key)
                .fetch_optional(&self.pool)
                .await
                .map_err(|e| db_err("get_setting", e))?;

        raw.map(|v| self.unseal(&v)).transpose()
    }

    pub async fn set_setting(&self, key: &str, value_json: &str) -> TransferResult<()> {
        let stored = self.seal(value_json)?;
        sqlx::query(
            r#"
            INSERT INTO app_settings (key, value_json, updated_at)
            VALUES (?, ?, ?)
            ON CONFLICT(key) DO UPDATE SET
                value_json = excluded.value_json,
                updated_at = excluded.updated_at
            "#,
        )
        .bind(key)
        .bind(stored)
        .bind(Utc::now().to_rfc3339())
        .execute(&self.pool)
        .await
        .map_err(|e| db_err("set_setting", e))?;
        Ok(())
    }

    pub async fn list_settings(&self) -> TransferResult<Vec<(String, String)>> {
        let rows = sqlx::query("SELECT key, value_json FROM app_settings ORDER BY key ASC")
            .fetch_all(&self.pool)
            .await
            .map_err(|e| db_err("list_settings", e))?;

        rows.iter()
            .map(|r| {
                let key: String = r.get("key");
                let raw: String = r.get("value_json");
                Ok((key, self.unseal(&raw)?))
            })
            .collect()
    }

    // -------------------------------------------------------------------------
    // Transfer Events (Audit Log)
    // -------------------------------------------------------------------------

    #[allow(clippy::too_many_arguments)]
    pub async fn record_event(
        &self,
        profile_id: Option<&str>,
        item_id: Option<&str>,
        file_task_id: Option<&str>,
        level: EventLevel,
        event_type: &str,
        message: &str,
        details_json: Option<&str>,
    ) -> TransferResult<i64> {
        let res = sqlx::query(
            r#"
            INSERT INTO transfer_events (
                profile_id, item_id, file_task_id, level, event_type, message, details_json, created_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?)
            "#,
        )
        .bind(profile_id)
        .bind(item_id)
        .bind(file_task_id)
        .bind(level.as_str())
        .bind(event_type)
        .bind(message)
        .bind(details_json)
        .bind(Utc::now().to_rfc3339())
        .execute(&self.pool)
        .await
        .map_err(|e| db_err("record_event", e))?;
        Ok(res.last_insert_rowid())
    }

    pub async fn list_events(
        &self,
        item_id: Option<&str>,
        limit: u32,
    ) -> TransferResult<Vec<TransferEvent>> {
        let rows = match item_id {
            Some(iid) => {
                sqlx::query(
                    "SELECT * FROM transfer_events WHERE item_id = ? ORDER BY id DESC LIMIT ?",
                )
                .bind(iid)
                .bind(i64::from(limit))
                .fetch_all(&self.pool)
                .await
            }
            None => {
                sqlx::query("SELECT * FROM transfer_events ORDER BY id DESC LIMIT ?")
                    .bind(i64::from(limit))
                    .fetch_all(&self.pool)
                    .await
            }
        }
        .map_err(|e| db_err("list_events", e))?;

        rows.iter()
            .map(|r| {
                let level_raw: String = r.get("level");
                let created_raw: String = r.get("created_at");
                Ok(TransferEvent {
                    id: r.get("id"),
                    profile_id: r.get("profile_id"),
                    item_id: r.get("item_id"),
                    file_task_id: r.get("file_task_id"),
                    level: EventLevel::parse(&level_raw)?,
                    event_type: r.get("event_type"),
                    message: r.get("message"),
                    details_json: r.get("details_json"),
                    created_at: parse_dt(&created_raw, "transfer_events.created_at")?,
                })
            })
            .collect()
    }
}

/// SQLite-backed [`ChunkLedger`] implementation (ADR-0003).
///
/// Tracks every byte range of a [`FileTask`] transactionally in the `chunks` table
/// and resets `in_flight` chunks to `pending` on reopen for crash/VPN-drop resume.
#[derive(Clone, Debug)]
pub struct SqliteChunkLedger {
    pool: SqlitePool,
    file_task_id: String,
}

impl SqliteChunkLedger {
    /// Open an existing chunk ledger for `file_task_id`, or seed the initial chunk
    /// rows from `(total_size, chunk_size)` if none exist yet.
    pub async fn open_or_create(
        pool: SqlitePool,
        file_task_id: impl Into<String>,
        total_size: u64,
        chunk_size: u64,
    ) -> TransferResult<Self> {
        let file_task_id = file_task_id.into();
        let existing_count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM chunks WHERE file_task_id = ?")
                .bind(&file_task_id)
                .fetch_one(&pool)
                .await
                .map_err(|e| db_err("count chunks", e))?;

        if existing_count == 0 {
            let planned = plan_chunks(total_size, chunk_size)?;
            if !planned.is_empty() {
                let mut tx = pool
                    .begin()
                    .await
                    .map_err(|e| db_err("seed chunks begin", e))?;
                for chunk in planned {
                    sqlx::query(
                        r#"
                        INSERT INTO chunks (
                            file_task_id, chunk_index, offset, length, state, attempts, last_error
                        ) VALUES (?, ?, ?, ?, 'pending', 0, NULL)
                        "#,
                    )
                    .bind(&file_task_id)
                    .bind(i64::from(chunk.index))
                    .bind(chunk.offset as i64)
                    .bind(chunk.length as i64)
                    .execute(&mut *tx)
                    .await
                    .map_err(|e| db_err("seed chunk row", e))?;
                }
                tx.commit()
                    .await
                    .map_err(|e| db_err("seed chunks commit", e))?;
            }
        }

        let ledger = Self { pool, file_task_id };
        // Always normalize stale in_flight rows on reopen.
        ledger.reset_in_flight().await?;
        Ok(ledger)
    }

    pub fn file_task_id(&self) -> &str {
        &self.file_task_id
    }
}

#[async_trait]
impl ChunkLedger for SqliteChunkLedger {
    async fn chunks(&self) -> TransferResult<Vec<ChunkRecord>> {
        let rows = sqlx::query(
            r#"
            SELECT chunk_index, offset, length, state, attempts, last_error
            FROM chunks
            WHERE file_task_id = ?
            ORDER BY chunk_index ASC
            "#,
        )
        .bind(&self.file_task_id)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| db_err("list chunks", e))?;

        rows.iter()
            .map(|r| {
                let state_raw: String = r.get("state");
                Ok(ChunkRecord {
                    index: r.get::<i64, _>("chunk_index") as u32,
                    offset: r.get::<i64, _>("offset") as u64,
                    length: r.get::<i64, _>("length") as u64,
                    state: ChunkState::parse(&state_raw)?,
                    attempts: r.get::<i64, _>("attempts") as u32,
                    last_error: r.get("last_error"),
                })
            })
            .collect()
    }

    async fn reset_in_flight(&self) -> TransferResult<usize> {
        let res = sqlx::query(
            "UPDATE chunks SET state = 'pending' WHERE file_task_id = ? AND state = 'in_flight'",
        )
        .bind(&self.file_task_id)
        .execute(&self.pool)
        .await
        .map_err(|e| db_err("reset_in_flight", e))?;
        Ok(res.rows_affected() as usize)
    }

    async fn mark_in_flight(&self, index: u32) -> TransferResult<u32> {
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|e| db_err("mark_in_flight begin", e))?;

        let res = sqlx::query(
            r#"
            UPDATE chunks
            SET state = 'in_flight', attempts = attempts + 1
            WHERE file_task_id = ? AND chunk_index = ?
            "#,
        )
        .bind(&self.file_task_id)
        .bind(i64::from(index))
        .execute(&mut *tx)
        .await
        .map_err(|e| db_err("mark_in_flight update", e))?;

        if res.rows_affected() == 0 {
            return Err(TransferError::Protocol(format!(
                "invalid chunk index {index} for file_task {}",
                self.file_task_id
            )));
        }

        let attempts: i64 = sqlx::query_scalar(
            "SELECT attempts FROM chunks WHERE file_task_id = ? AND chunk_index = ?",
        )
        .bind(&self.file_task_id)
        .bind(i64::from(index))
        .fetch_one(&mut *tx)
        .await
        .map_err(|e| db_err("mark_in_flight select", e))?;

        tx.commit()
            .await
            .map_err(|e| db_err("mark_in_flight commit", e))?;

        Ok(attempts as u32)
    }

    async fn mark_written(&self, index: u32) -> TransferResult<()> {
        let res = sqlx::query(
            r#"
            UPDATE chunks
            SET state = 'written', last_error = NULL
            WHERE file_task_id = ? AND chunk_index = ?
            "#,
        )
        .bind(&self.file_task_id)
        .bind(i64::from(index))
        .execute(&self.pool)
        .await
        .map_err(|e| db_err("mark_written", e))?;

        if res.rows_affected() == 0 {
            return Err(TransferError::Protocol(format!(
                "invalid chunk index {index} for file_task {}",
                self.file_task_id
            )));
        }
        Ok(())
    }

    async fn mark_failed(
        &self,
        index: u32,
        error: String,
        permanent_or_exhausted: bool,
    ) -> TransferResult<()> {
        let next_state = if permanent_or_exhausted {
            ChunkState::Failed
        } else {
            ChunkState::Pending
        };
        let res = sqlx::query(
            r#"
            UPDATE chunks
            SET state = ?, last_error = ?
            WHERE file_task_id = ? AND chunk_index = ?
            "#,
        )
        .bind(next_state.as_str())
        .bind(error)
        .bind(&self.file_task_id)
        .bind(i64::from(index))
        .execute(&self.pool)
        .await
        .map_err(|e| db_err("mark_failed", e))?;

        if res.rows_affected() == 0 {
            return Err(TransferError::Protocol(format!(
                "invalid chunk index {index} for file_task {}",
                self.file_task_id
            )));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_profile(id: &str, name: &str) -> Profile {
        let now = Utc::now();
        Profile {
            id: id.into(),
            name: name.into(),
            enabled: true,
            source_config_json: r#"{"kind":"qbittorrent","password":"secret"}"#.into(),
            transport_config_json: r#"{"kind":"webdav","password":"secret"}"#.into(),
            verifier_config_json: r#"{"kind":"ssh_hash","ssh_key":"PRIVATE"}"#.into(),
            staging_dir: PathBuf::from("/tmp/staging"),
            destination_dir: PathBuf::from("/tmp/dest"),
            archive_policy: ArchiveRetentionPolicy::KeepArchives,
            auto_extract: true,
            file_excludes: vec!["**/Sample/**".into(), "*.url".into()],
            max_streams_per_file: Some(6),
            chunk_size_bytes: Some(8 * 1024 * 1024),
            min_free_space_bytes: 10 * 1024 * 1024 * 1024,
            created_at: now,
            updated_at: now,
        }
    }

    #[tokio::test]
    async fn profile_credentials_are_encrypted_at_rest() {
        let secret = Arc::new(SecretBox::generate());
        let store = Store::open_in_memory(Some(secret)).await.unwrap();
        let profile = sample_profile("prof-1", "Ultra TV");

        store.create_profile(&profile).await.unwrap();

        // Raw DB column must hold ciphertext, never plaintext credentials.
        let raw_transport: String =
            sqlx::query_scalar("SELECT transport_config_json FROM profiles WHERE id = 'prof-1'")
                .fetch_one(store.pool())
                .await
                .unwrap();
        assert!(SecretBox::is_encrypted(&raw_transport));
        assert!(!raw_transport.contains("secret"));

        // Reading through Store transparently decrypts.
        let loaded = store.get_profile("prof-1").await.unwrap().unwrap();
        assert_eq!(loaded.transport_config_json, profile.transport_config_json);
        assert_eq!(loaded.file_excludes, profile.file_excludes);
    }

    #[tokio::test]
    async fn sqlite_chunk_ledger_persists_and_resets_in_flight_on_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("interseed.db");

        let file_task_id = {
            let store = Store::open(&db_path, None).await.unwrap();
            store
                .create_profile(&sample_profile("p1", "Main"))
                .await
                .unwrap();
            let (item, inserted) = store
                .upsert_discovered_item(&NewDiscoveredItem {
                    profile_id: "p1".into(),
                    external_id: "hash-abc".into(),
                    name: "Movie.mkv".into(),
                    remote_root: "/downloads/Movie.mkv".into(),
                    total_size: 30,
                    metadata: ItemMetadata::default(),
                })
                .await
                .unwrap();
            assert!(inserted);

            let tasks = store
                .create_file_tasks(
                    &item.id,
                    &[NewFileTask {
                        relative_path: "Movie.mkv".into(),
                        remote_path: "/downloads/Movie.mkv".into(),
                        size: 30,
                        remote_mtime: None,
                        remote_etag: None,
                        chunk_size: 10,
                    }],
                )
                .await
                .unwrap();
            let ft_id = tasks[0].id.clone();

            let ledger = store.chunk_ledger(&ft_id, 30, 10).await.unwrap();
            assert_eq!(ledger.mark_in_flight(0).await.unwrap(), 1);
            ledger.mark_written(0).await.unwrap();
            assert_eq!(ledger.mark_in_flight(1).await.unwrap(), 1);
            assert!(!ledger.is_complete().await.unwrap());
            ft_id
        };

        // Reopen database as if recovering from crash / VPN drop.
        let store = Store::open(&db_path, None).await.unwrap();
        let ledger = store.chunk_ledger(&file_task_id, 30, 10).await.unwrap();
        let chunks = ledger.chunks().await.unwrap();
        assert_eq!(chunks.len(), 3);
        assert_eq!(chunks[0].state, ChunkState::Written);
        assert_eq!(chunks[1].state, ChunkState::Pending);
        assert_eq!(chunks[1].attempts, 1);
        assert_eq!(chunks[2].state, ChunkState::Pending);

        ledger.mark_in_flight(1).await.unwrap();
        ledger.mark_written(1).await.unwrap();
        ledger.mark_in_flight(2).await.unwrap();
        ledger.mark_written(2).await.unwrap();
        assert!(ledger.is_complete().await.unwrap());
    }

    #[tokio::test]
    async fn item_lifecycle_idempotency_and_force_resync() {
        let store = Store::open_in_memory(None).await.unwrap();
        store
            .create_profile(&sample_profile("p1", "Movies"))
            .await
            .unwrap();

        let disc = NewDiscoveredItem {
            profile_id: "p1".into(),
            external_id: "torrent-123".into(),
            name: "Film.2026".into(),
            remote_root: "/downloads/Film.2026".into(),
            total_size: 1024,
            metadata: ItemMetadata {
                category: Some("radarr".into()),
                tags: vec!["4k".into()],
                ..Default::default()
            },
        };
        let (item, inserted) = store.upsert_discovered_item(&disc).await.unwrap();
        assert!(inserted);
        assert_eq!(item.state, ItemState::Discovered);

        // Illegal jump must fail.
        assert!(
            store
                .transition_item_state(&item.id, ItemState::Committed, None)
                .await
                .is_err()
        );

        // Legal pipeline walk to Committed.
        for next in [
            ItemState::Queued,
            ItemState::Downloading,
            ItemState::Verifying,
            ItemState::Committing,
            ItemState::Committed,
        ] {
            store
                .transition_item_state(&item.id, next, None)
                .await
                .unwrap();
        }
        let committed = store.get_item(&item.id).await.unwrap().unwrap();
        assert_eq!(committed.state, ItemState::Committed);
        assert!(committed.committed_at.is_some());

        // Re-discovering a Committed item must NOT reset it.
        let (again, inserted_again) = store.upsert_discovered_item(&disc).await.unwrap();
        assert!(!inserted_again);
        assert_eq!(again.state, ItemState::Committed);

        // Force Re-sync resets item to Queued and clears file_tasks.
        let resynced = store.force_resync_item(&item.id).await.unwrap();
        assert_eq!(resynced.state, ItemState::Queued);
        assert!(resynced.committed_at.is_none());

        // Audit events recorded every transition + force_resync.
        let events = store.list_events(Some(&item.id), 20).await.unwrap();
        assert_eq!(events.len(), 6);
    }
}
