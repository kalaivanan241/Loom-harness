use sqlx::{PgConnection, PgPool};

use crate::doctype::meta::{Meta, STANDARD_FIELDS};
use crate::error::{LoomError, LoomResult};
use crate::ident::quote_ident;

pub use crate::auth::{hash_password, verify_password};

/// Create system tables required by the framework.
/// These are internal tables prefixed with `__`.
pub async fn migrate_system_tables(pool: &PgPool) -> LoomResult<()> {
    // __doctype: stores DocType metadata as JSONB
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS \"__doctype\" (
            name VARCHAR(140) PRIMARY KEY,
            module VARCHAR(140),
            meta JSONB NOT NULL,
            modified TIMESTAMP DEFAULT NOW()
        )",
    )
    .execute(pool)
    .await
    .map_err(|e| LoomError::Internal(format!("Failed to create __doctype table: {}", e)))?;

    // __naming_series: counters for series-based naming
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS \"__naming_series\" (
            name VARCHAR(140) PRIMARY KEY,
            current BIGINT NOT NULL DEFAULT 0
        )",
    )
    .execute(pool)
    .await
    .map_err(|e| LoomError::Internal(format!("Failed to create __naming_series table: {}", e)))?;

    // __script: stores Rhai scripts for DocTypes
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS \"__script\" (
            name VARCHAR(140) PRIMARY KEY,
            doctype VARCHAR(140),
            script TEXT NOT NULL,
            modified TIMESTAMP DEFAULT NOW()
        )",
    )
    .execute(pool)
    .await
    .map_err(|e| LoomError::Internal(format!("Failed to create __script table: {}", e)))?;

    // __user_api_key: stores API keys for token-based auth
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS \"__user_api_key\" (
            api_key VARCHAR(140) PRIMARY KEY,
            api_secret VARCHAR(140) NOT NULL,
            user_name VARCHAR(140) NOT NULL
        )",
    )
    .execute(pool)
    .await
    .map_err(|e| LoomError::Internal(format!("Failed to create __user_api_key table: {}", e)))?;

    // API secrets are stored hashed; hash any plaintext secrets from older
    // versions and blank them.
    sqlx::query(
        "ALTER TABLE \"__user_api_key\" ADD COLUMN IF NOT EXISTS api_secret_hash VARCHAR(64)",
    )
    .execute(pool)
    .await
    .map_err(|e| LoomError::Internal(format!("Failed to migrate __user_api_key: {}", e)))?;
    sqlx::query(
        "UPDATE \"__user_api_key\" SET api_secret_hash = encode(sha256(convert_to(api_secret, 'UTF8')), 'hex'), api_secret = '' \
         WHERE api_secret_hash IS NULL AND api_secret <> ''",
    )
    .execute(pool)
    .await
    .map_err(|e| LoomError::Internal(format!("Failed to hash API secrets: {}", e)))?;

    // __customization: per-site DocType customizations (field overrides + client scripts)
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS \"__customization\" (
            doctype VARCHAR(140) PRIMARY KEY,
            overrides JSONB NOT NULL DEFAULT '{}',
            client_script TEXT DEFAULT '',
            modified TIMESTAMP DEFAULT NOW()
        )",
    )
    .execute(pool)
    .await
    .map_err(|e| LoomError::Internal(format!("Failed to create __customization table: {}", e)))?;

    // __user: stores user accounts
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS \"__user\" (
            email VARCHAR(140) PRIMARY KEY,
            password_hash VARCHAR(256) NOT NULL,
            full_name VARCHAR(140) DEFAULT '',
            enabled BOOLEAN DEFAULT TRUE,
            roles JSONB DEFAULT '[]',
            creation TIMESTAMP DEFAULT NOW(),
            modified TIMESTAMP DEFAULT NOW()
        )",
    )
    .execute(pool)
    .await
    .map_err(|e| LoomError::Internal(format!("Failed to create __user table: {}", e)))?;

    // __session: stores active login sessions
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS \"__session\" (
            sid VARCHAR(64) PRIMARY KEY,
            user_email VARCHAR(140) NOT NULL,
            created TIMESTAMP DEFAULT NOW(),
            expires TIMESTAMP NOT NULL
        )",
    )
    .execute(pool)
    .await
    .map_err(|e| LoomError::Internal(format!("Failed to create __session table: {}", e)))?;

    // __site_config: stores site-level configuration (theme, branding, etc.)
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS \"__site_config\" (
            key VARCHAR(140) PRIMARY KEY,
            value JSONB NOT NULL,
            modified TIMESTAMP DEFAULT NOW()
        )",
    )
    .execute(pool)
    .await
    .map_err(|e| LoomError::Internal(format!("Failed to create __site_config table: {}", e)))?;

    // __user_settings: stores per-user settings (sidebar, list views, etc.)
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS \"__user_settings\" (
            user_email VARCHAR(140) NOT NULL,
            key VARCHAR(140) NOT NULL,
            value JSONB NOT NULL,
            modified TIMESTAMP DEFAULT NOW(),
            PRIMARY KEY (user_email, key)
        )",
    )
    .execute(pool)
    .await
    .map_err(|e| LoomError::Internal(format!("Failed to create __user_settings table: {}", e)))?;

    // __list_view: a DocType's list views (table, board, gallery, timeline).
    // Shared ones everyone who can read the DocType sees; personal ones
    // only their owner. Personal views used to live in __user_settings
    // (`list_view:<doctype>`); they move here once.
    for ddl in [
        "CREATE TABLE IF NOT EXISTS \"__list_view\" (
            id VARCHAR(32) PRIMARY KEY,
            doctype VARCHAR(140) NOT NULL,
            name VARCHAR(140) NOT NULL,
            kind VARCHAR(20) NOT NULL DEFAULT 'table',
            config JSONB NOT NULL DEFAULT '{}',
            owner VARCHAR(140) NOT NULL,
            shared BOOLEAN NOT NULL DEFAULT FALSE,
            is_default BOOLEAN NOT NULL DEFAULT FALSE,
            position INTEGER NOT NULL DEFAULT 0,
            created TIMESTAMP DEFAULT NOW(),
            modified TIMESTAMP DEFAULT NOW()
        )",
        "CREATE INDEX IF NOT EXISTS \"__list_view_doctype\" ON \"__list_view\" (doctype, shared, owner)",
        "INSERT INTO \"__list_view\" (id, doctype, name, kind, config, owner, shared, is_default, position) \
         SELECT md5(s.user_email || chr(31) || s.key || chr(31) || (v->>'name')), substring(s.key FROM 11), \
                left(v->>'name', 140), 'table', \
                jsonb_build_object('filters', COALESCE(v->'filters', '[]'::jsonb), 'columns', COALESCE(v->'columns', '[]'::jsonb), \
                                   'sort_field', v->'sort_field', 'sort_order', v->'sort_order'), \
                s.user_email, FALSE, COALESCE((v->>'is_default')::boolean, FALSE), t.ord::int \
         FROM \"__user_settings\" s, jsonb_array_elements(CASE WHEN jsonb_typeof(s.value->'views') = 'array' THEN s.value->'views' ELSE '[]'::jsonb END) WITH ORDINALITY AS t(v, ord) \
         WHERE s.key LIKE 'list\\_view:%' AND COALESCE(v->>'name', '') <> '' \
         ON CONFLICT (id) DO NOTHING",
        "DELETE FROM \"__user_settings\" WHERE key LIKE 'list\\_view:%'",
    ] {
        sqlx::query(ddl)
            .execute(pool)
            .await
            .map_err(|e| LoomError::Internal(format!("Failed to migrate list views: {}", e)))?;
    }

    // __user_permission: link-based row filtering per user
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS \"__user_permission\" (
            id BIGSERIAL PRIMARY KEY,
            user_email VARCHAR(140) NOT NULL,
            allow VARCHAR(140) NOT NULL,
            for_value VARCHAR(140) NOT NULL,
            applicable_for VARCHAR(140),
            is_default BOOLEAN DEFAULT FALSE
        )",
    )
    .execute(pool)
    .await
    .map_err(|e| LoomError::Internal(format!("Failed to create __user_permission table: {}", e)))?;

    sqlx::query(
        "CREATE INDEX IF NOT EXISTS idx_user_perm_user ON \"__user_permission\" (user_email)",
    )
    .execute(pool)
    .await
    .ok();

    // __job_queue: background job queue with named queues and priority
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS \"__job_queue\" (
            id BIGSERIAL PRIMARY KEY,
            method VARCHAR(280) NOT NULL,
            args JSONB DEFAULT '{}',
            queue VARCHAR(60) NOT NULL DEFAULT 'default',
            priority INTEGER NOT NULL DEFAULT 0,
            status VARCHAR(20) NOT NULL DEFAULT 'queued',
            attempts INTEGER DEFAULT 0,
            max_retries INTEGER DEFAULT 3,
            error TEXT,
            created TIMESTAMP DEFAULT NOW(),
            started TIMESTAMP,
            finished TIMESTAMP
        )",
    )
    .execute(pool)
    .await
    .map_err(|e| LoomError::Internal(format!("Failed to create __job_queue table: {}", e)))?;

    // Index for fast dequeue: queue + status + priority
    sqlx::query(
        "CREATE INDEX IF NOT EXISTS idx_job_queue_dequeue ON \"__job_queue\" (queue, status, priority DESC, id)",
    )
    .execute(pool)
    .await
    .ok();

    // Add columns if table already existed (migration for existing installs)
    sqlx::query("ALTER TABLE \"__job_queue\" ADD COLUMN IF NOT EXISTS queue VARCHAR(60) NOT NULL DEFAULT 'default'")
        .execute(pool).await.ok();
    sqlx::query(
        "ALTER TABLE \"__job_queue\" ADD COLUMN IF NOT EXISTS priority INTEGER NOT NULL DEFAULT 0",
    )
    .execute(pool)
    .await
    .ok();

    // Delayed, deduplicated and owned jobs. A dedupe key is unique among
    // queued and running jobs only, so the same key can run again later.
    for ddl in [
        "ALTER TABLE \"__job_queue\" ADD COLUMN IF NOT EXISTS run_at TIMESTAMPTZ NOT NULL DEFAULT NOW()",
        "ALTER TABLE \"__job_queue\" ADD COLUMN IF NOT EXISTS dedupe_key VARCHAR(280)",
        "ALTER TABLE \"__job_queue\" ADD COLUMN IF NOT EXISTS owner VARCHAR(140)",
        "CREATE UNIQUE INDEX IF NOT EXISTS idx_job_queue_dedupe ON \"__job_queue\" (dedupe_key) \
         WHERE dedupe_key IS NOT NULL AND status IN ('queued', 'running')",
        "CREATE INDEX IF NOT EXISTS idx_job_queue_owner ON \"__job_queue\" (owner) WHERE owner IS NOT NULL",
        // One row per scheduled task and minute: whichever process inserts
        // it enqueues the job, so N processes still run a task once.
        "CREATE TABLE IF NOT EXISTS \"__scheduler_run\" (
            task_id VARCHAR(280) NOT NULL,
            slot TIMESTAMPTZ NOT NULL,
            created TIMESTAMPTZ NOT NULL DEFAULT NOW(),
            PRIMARY KEY (task_id, slot)
        )",
        // Events written in a document's transaction and delivered after it
        // commits (after_commit hooks, later webhooks).
        "CREATE TABLE IF NOT EXISTS \"__outbox\" (
            id BIGSERIAL PRIMARY KEY,
            event VARCHAR(40) NOT NULL,
            doctype VARCHAR(140) NOT NULL,
            docname VARCHAR(140) NOT NULL,
            doc JSONB NOT NULL DEFAULT '{}',
            user_email VARCHAR(140) NOT NULL,
            created TIMESTAMPTZ NOT NULL DEFAULT NOW(),
            dispatched_at TIMESTAMPTZ
        )",
        "CREATE INDEX IF NOT EXISTS idx_outbox_pending ON \"__outbox\" (id) WHERE dispatched_at IS NULL",
    ] {
        sqlx::query(ddl)
            .execute(pool)
            .await
            .map_err(|e| LoomError::Internal(format!("Failed to migrate the job queue: {}", e)))?;
    }

    // __plugin_registration: what each active plugin registered (hooks,
    // routes, jobs, schedules, services). Every process upserts the same
    // rows; disabling a plugin must leave none.
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS \"__plugin_registration\" (
            plugin VARCHAR(64) NOT NULL,
            version VARCHAR(64) NOT NULL,
            kind VARCHAR(20) NOT NULL,
            key VARCHAR(400) NOT NULL,
            detail JSONB NOT NULL DEFAULT '{}',
            created TIMESTAMPTZ NOT NULL DEFAULT NOW(),
            PRIMARY KEY (plugin, kind, key)
        )",
    )
    .execute(pool)
    .await
    .map_err(|e| LoomError::Internal(format!("Failed to migrate plugin tables: {}", e)))?;

    // __plugin_kv: ctx.kv, per plugin. __plugin_log: ctx.log, the last
    // 10,000 lines per plugin, for the observability page.
    for ddl in [
        "CREATE TABLE IF NOT EXISTS \"__plugin_kv\" (
            plugin VARCHAR(64) NOT NULL,
            key VARCHAR(200) NOT NULL,
            value JSONB NOT NULL,
            expires_at TIMESTAMPTZ,
            modified TIMESTAMPTZ NOT NULL DEFAULT NOW(),
            PRIMARY KEY (plugin, key)
        )",
        "CREATE TABLE IF NOT EXISTS \"__plugin_log\" (
            id BIGSERIAL PRIMARY KEY,
            plugin VARCHAR(64) NOT NULL,
            level VARCHAR(10) NOT NULL,
            message TEXT NOT NULL,
            fields JSONB NOT NULL DEFAULT 'null',
            user_email VARCHAR(140) NOT NULL DEFAULT '',
            created TIMESTAMPTZ NOT NULL DEFAULT NOW()
        )",
        "CREATE INDEX IF NOT EXISTS idx_plugin_log_plugin ON \"__plugin_log\" (plugin, id)",
        // Installed plugins: the admin's choice (state) and the running
        // version. Every process activates what this says.
        "CREATE TABLE IF NOT EXISTS \"__plugin\" (
            name VARCHAR(64) PRIMARY KEY,
            namespace VARCHAR(16) NOT NULL UNIQUE,
            version VARCHAR(64) NOT NULL,
            state VARCHAR(10) NOT NULL DEFAULT 'disabled',
            disabled_reason TEXT,
            last_errors JSONB NOT NULL DEFAULT '[]',
            approved_permissions JSONB NOT NULL DEFAULT '[]',
            limits JSONB NOT NULL DEFAULT '{}',
            trusted BOOLEAN NOT NULL DEFAULT FALSE,
            modified TIMESTAMPTZ NOT NULL DEFAULT NOW()
        )",
        // Every version ever installed, so a rollback can return to one.
        "CREATE TABLE IF NOT EXISTS \"__plugin_version\" (
            plugin VARCHAR(64) NOT NULL,
            version VARCHAR(64) NOT NULL,
            manifest JSONB NOT NULL,
            package_sha256 CHAR(64) NOT NULL,
            installed_by VARCHAR(140) NOT NULL DEFAULT '',
            doctypes JSONB NOT NULL DEFAULT '[]',
            created TIMESTAMPTZ NOT NULL DEFAULT NOW(),
            PRIMARY KEY (plugin, version)
        )",
        // .loomplugin packages, stored once each (20 MB cap at upload).
        "CREATE TABLE IF NOT EXISTS \"__plugin_package\" (
            sha256 CHAR(64) PRIMARY KEY,
            bytes BYTEA NOT NULL,
            size BIGINT NOT NULL,
            created TIMESTAMPTZ NOT NULL DEFAULT NOW()
        )",
        "CREATE TABLE IF NOT EXISTS \"__plugin_settings\" (
            plugin VARCHAR(64) PRIMARY KEY,
            value JSONB NOT NULL DEFAULT '{}',
            modified TIMESTAMPTZ NOT NULL DEFAULT NOW()
        )",
        "CREATE TABLE IF NOT EXISTS \"__plugin_audit\" (
            id BIGSERIAL PRIMARY KEY,
            plugin VARCHAR(64) NOT NULL,
            action VARCHAR(40) NOT NULL,
            user_email VARCHAR(140) NOT NULL,
            detail JSONB NOT NULL DEFAULT '{}',
            created TIMESTAMPTZ NOT NULL DEFAULT NOW()
        )",
        // Notices for people in the desk (a plugin disabled by the circuit
        // breaker, for one).
        "CREATE TABLE IF NOT EXISTS \"__notification\" (
            id BIGSERIAL PRIMARY KEY,
            user_email VARCHAR(140) NOT NULL,
            subject TEXT NOT NULL,
            message TEXT NOT NULL DEFAULT '',
            link TEXT,
            seen BOOLEAN NOT NULL DEFAULT FALSE,
            created TIMESTAMPTZ NOT NULL DEFAULT NOW()
        )",
        "CREATE INDEX IF NOT EXISTS idx_notification_user ON \"__notification\" (user_email, seen, id)",
        // Email waiting to be sent, and what became of it. A queue job
        // (`email:deliver`) sends each one.
        "CREATE TABLE IF NOT EXISTS \"__email_queue\" (
            id BIGSERIAL PRIMARY KEY,
            plugin VARCHAR(64),
            user_email VARCHAR(140) NOT NULL,
            recipients JSONB NOT NULL,
            subject TEXT NOT NULL,
            text_body TEXT,
            html_body TEXT,
            reply_to TEXT,
            status VARCHAR(10) NOT NULL DEFAULT 'queued',
            attempts INT NOT NULL DEFAULT 0,
            error TEXT,
            message_id TEXT,
            created TIMESTAMPTZ NOT NULL DEFAULT NOW(),
            sent_at TIMESTAMPTZ
        )",
        "CREATE INDEX IF NOT EXISTS idx_email_queue_plugin ON \"__email_queue\" (plugin, created)",
        // Realtime messages too big for a NOTIFY payload, passed by id.
        "CREATE TABLE IF NOT EXISTS \"__realtime_payload\" (
            id BIGSERIAL PRIMARY KEY,
            data JSONB NOT NULL,
            created TIMESTAMPTZ NOT NULL DEFAULT NOW()
        )",
        // Plugin Studio: sessions (each with a sandbox schema while open),
        // their workspace files, and everything that happened in them.
        "CREATE TABLE IF NOT EXISTS \"__studio_session\" (
            id VARCHAR(32) PRIMARY KEY,
            user_email VARCHAR(140) NOT NULL,
            title TEXT NOT NULL DEFAULT '',
            status VARCHAR(10) NOT NULL DEFAULT 'open',
            schema_name VARCHAR(64),
            plugin VARCHAR(64),
            real_sample BOOLEAN NOT NULL DEFAULT FALSE,
            approved_hosts JSONB NOT NULL DEFAULT '[]',
            ai_session VARCHAR(32),
            created TIMESTAMPTZ NOT NULL DEFAULT NOW(),
            last_active TIMESTAMPTZ NOT NULL DEFAULT NOW(),
            closed TIMESTAMPTZ
        )",
        "CREATE TABLE IF NOT EXISTS \"__studio_file\" (
            session_id VARCHAR(32) NOT NULL,
            path VARCHAR(255) NOT NULL,
            content TEXT NOT NULL,
            modified TIMESTAMPTZ NOT NULL DEFAULT NOW(),
            PRIMARY KEY (session_id, path)
        )",
        "CREATE TABLE IF NOT EXISTS \"__studio_event\" (
            id BIGSERIAL PRIMARY KEY,
            session_id VARCHAR(32) NOT NULL,
            user_email VARCHAR(140) NOT NULL,
            kind VARCHAR(40) NOT NULL,
            detail JSONB NOT NULL DEFAULT '{}',
            created TIMESTAMPTZ NOT NULL DEFAULT NOW()
        )",
        "CREATE INDEX IF NOT EXISTS idx_studio_event_session ON \"__studio_event\" (session_id, id)",
        // What a Studio proposal was proven with, shown beside its changeset.
        "CREATE TABLE IF NOT EXISTS \"__studio_proposal\" (
            changeset VARCHAR(140) PRIMARY KEY,
            session_id VARCHAR(32) NOT NULL,
            plugin VARCHAR(64) NOT NULL,
            version VARCHAR(40) NOT NULL,
            test_report JSONB NOT NULL,
            dry_run JSONB NOT NULL,
            created TIMESTAMPTZ NOT NULL DEFAULT NOW()
        )",
        // What each plugin used, per minute (observability, quotas).
        "CREATE TABLE IF NOT EXISTS \"__plugin_usage\" (
            plugin VARCHAR(64) NOT NULL,
            minute TIMESTAMPTZ NOT NULL,
            invocations BIGINT NOT NULL DEFAULT 0,
            errors BIGINT NOT NULL DEFAULT 0,
            cpu_ms BIGINT NOT NULL DEFAULT 0,
            host_calls BIGINT NOT NULL DEFAULT 0,
            http_calls BIGINT NOT NULL DEFAULT 0,
            llm_tokens BIGINT NOT NULL DEFAULT 0,
            peak_memory BIGINT NOT NULL DEFAULT 0,
            PRIMARY KEY (plugin, minute)
        )",
        // ctx.secrets: AES-256-GCM under the site's encryption_key.
        "CREATE TABLE IF NOT EXISTS \"__plugin_secret\" (
            plugin VARCHAR(64) NOT NULL,
            name VARCHAR(64) NOT NULL,
            nonce BYTEA NOT NULL,
            value BYTEA NOT NULL,
            modified TIMESTAMPTZ NOT NULL DEFAULT NOW(),
            PRIMARY KEY (plugin, name)
        )",
    ] {
        sqlx::query(ddl)
            .execute(pool)
            .await
            .map_err(|e| LoomError::Internal(format!("Failed to migrate plugin tables: {}", e)))?;
    }

    // __ai_session / __ai_message: assistant conversations, for auditing
    for ddl in [
        "CREATE TABLE IF NOT EXISTS \"__ai_session\" (
            id VARCHAR(64) PRIMARY KEY,
            user_email VARCHAR(140) NOT NULL,
            title VARCHAR(280) NOT NULL DEFAULT '',
            model VARCHAR(140) NOT NULL DEFAULT '',
            prompt_version VARCHAR(20) NOT NULL DEFAULT '',
            input_tokens BIGINT NOT NULL DEFAULT 0,
            output_tokens BIGINT NOT NULL DEFAULT 0,
            cost_usd NUMERIC(12, 6) NOT NULL DEFAULT 0,
            tool_calls INTEGER NOT NULL DEFAULT 0,
            created TIMESTAMP DEFAULT NOW(),
            modified TIMESTAMP DEFAULT NOW()
        )",
        "CREATE TABLE IF NOT EXISTS \"__ai_message\" (
            id BIGSERIAL PRIMARY KEY,
            session_id VARCHAR(64) NOT NULL REFERENCES \"__ai_session\"(id) ON DELETE CASCADE,
            seq INTEGER NOT NULL,
            role VARCHAR(20) NOT NULL,
            content JSONB NOT NULL,
            created TIMESTAMP DEFAULT NOW(),
            UNIQUE (session_id, seq)
        )",
        // History: archived conversations are hidden from the list; one
        // message is worked on at a time; the last run's error is kept.
        "ALTER TABLE \"__ai_session\" ADD COLUMN IF NOT EXISTS archived BOOLEAN NOT NULL DEFAULT FALSE",
        "ALTER TABLE \"__ai_session\" ADD COLUMN IF NOT EXISTS working_since TIMESTAMP",
        "ALTER TABLE \"__ai_session\" ADD COLUMN IF NOT EXISTS last_error TEXT",
        "CREATE INDEX IF NOT EXISTS \"__ai_session_user_modified\" ON \"__ai_session\" (user_email, modified DESC)",
    ] {
        sqlx::query(ddl).execute(pool).await.map_err(|e| {
            LoomError::Internal(format!("Failed to create assistant tables: {}", e))
        })?;
    }

    // __test_data: records created by the assistant as sample/test data
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS \"__test_data\" (
            doctype VARCHAR(140) NOT NULL,
            docname VARCHAR(140) NOT NULL,
            created_by VARCHAR(140) NOT NULL,
            created TIMESTAMP DEFAULT NOW(),
            PRIMARY KEY (doctype, docname)
        )",
    )
    .execute(pool)
    .await
    .map_err(|e| LoomError::Internal(format!("Failed to create __test_data table: {}", e)))?;

    // __activity: stores document activity / audit trail
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS \"__activity\" (
            id BIGSERIAL PRIMARY KEY,
            doctype VARCHAR(140) NOT NULL,
            docname VARCHAR(140) NOT NULL,
            action VARCHAR(40) NOT NULL,
            user_email VARCHAR(140) NOT NULL,
            timestamp TIMESTAMP DEFAULT NOW(),
            data JSONB DEFAULT '{}'
        )",
    )
    .execute(pool)
    .await
    .map_err(|e| LoomError::Internal(format!("Failed to create __activity table: {}", e)))?;

    sqlx::query("CREATE INDEX IF NOT EXISTS idx_activity_doc ON \"__activity\" (doctype, docname)")
        .execute(pool)
        .await
        .ok();

    // Seed Administrator user if not exists
    let admin_exists: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM \"__user\" WHERE email = 'Administrator')",
    )
    .fetch_one(pool)
    .await
    .unwrap_or(false);

    if !admin_exists {
        // Default password: "admin" — user should change on first login
        let hash = hash_password("admin");
        sqlx::query(
            "INSERT INTO \"__user\" (email, password_hash, full_name, roles) VALUES ('Administrator', $1, 'Administrator', '[\"Administrator\", \"System Manager\", \"All\"]')"
        )
        .bind(&hash)
        .execute(pool)
        .await
        .map_err(|e| LoomError::Internal(format!("Failed to seed admin user: {}", e)))?;
        tracing::info!("Seeded default Administrator user (password: admin)");
    }

    tracing::info!("System tables created/verified");
    Ok(())
}

/// Seed the Administrator user into the User DocType table if it exists but admin is missing.
/// Call this after core DocTypes are loaded and migrated.
pub async fn seed_admin_to_doctype_table(pool: &PgPool) -> LoomResult<()> {
    let user_table = crate::doctype::meta::doctype_table_name("User");

    // Check if User table exists
    let table_exists: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT FROM information_schema.tables WHERE table_name = $1)",
    )
    .bind(&user_table)
    .fetch_one(pool)
    .await
    .unwrap_or(false);

    if !table_exists {
        return Ok(());
    }

    // Check if Administrator already exists
    let sql = format!(
        "SELECT EXISTS (SELECT 1 FROM {} WHERE id = 'Administrator')",
        quote_ident(&user_table)
    );
    let admin_exists: bool = sqlx::query_scalar(&sql)
        .fetch_one(pool)
        .await
        .unwrap_or(false);

    let now = chrono::Utc::now()
        .format("%Y-%m-%d %H:%M:%S%.6f")
        .to_string();

    if !admin_exists {
        // Copy from __user if it exists there
        let legacy_admin: Option<(String, String)> = sqlx::query_as(
            "SELECT password_hash, full_name FROM \"__user\" WHERE email = 'Administrator'",
        )
        .fetch_optional(pool)
        .await
        .unwrap_or(None);

        let (password_hash, full_name) =
            legacy_admin.unwrap_or_else(|| (hash_password("admin"), "Administrator".to_string()));

        let sql = format!(
        "INSERT INTO {} (id, email, full_name, password_hash, enabled, roles_json, owner, creation, modified, modified_by, docstatus) \
         VALUES ('Administrator', 'Administrator', $1, $2, 'true', '[\"Administrator\", \"System Manager\", \"All\"]', 'Administrator', $3::TIMESTAMP, $3::TIMESTAMP, 'Administrator', 0) \
         ON CONFLICT (id) DO NOTHING", quote_ident(&user_table)
);
        sqlx::query(&sql)
            .bind(&full_name)
            .bind(&password_hash)
            .bind(&now)
            .execute(pool)
            .await
            .map_err(|e| {
                LoomError::Internal(format!("Failed to seed admin to {}: {}", user_table, e))
            })?;

        tracing::info!("Seeded Administrator into {}", user_table);
    } // end if !admin_exists

    // Seed default roles into Role DocType table
    let role_table = crate::doctype::meta::doctype_table_name("Role");
    let role_table_exists: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT FROM information_schema.tables WHERE table_name = $1)",
    )
    .bind(&role_table)
    .fetch_one(pool)
    .await
    .unwrap_or(false);

    if role_table_exists {
        let default_roles = [
            ("Administrator", "Full system access", "Core", false),
            (
                "System Manager",
                "Can manage users, roles, and settings",
                "Core",
                false,
            ),
            ("All", "Default role assigned to every user", "Core", false),
            ("Guest", "Unauthenticated users", "Core", false),
        ];

        for (role_name, description, module, is_custom) in &default_roles {
            let check_sql = format!(
                "SELECT EXISTS (SELECT 1 FROM {} WHERE id = $1)",
                quote_ident(&role_table)
            );
            let exists: bool = sqlx::query_scalar(&check_sql)
                .bind(role_name)
                .fetch_one(pool)
                .await
                .unwrap_or(false);

            if !exists {
                let insert_sql = format!(
                    "INSERT INTO {} (id, role_name, module, description, is_custom, owner, creation, modified, modified_by, docstatus) \
                     VALUES ($1, $1, $2, $3, $4, 'Administrator', $5::TIMESTAMP, $5::TIMESTAMP, 'Administrator', 0)", quote_ident(&role_table)
);
                sqlx::query(&insert_sql)
                    .bind(role_name)
                    .bind(module)
                    .bind(description)
                    .bind(is_custom.to_string())
                    .bind(&now)
                    .execute(pool)
                    .await
                    .ok();
            }
        }
        tracing::info!("Seeded default roles into {}", role_table);
    }

    // Seed System app in installed_apps if not present
    let existing_apps: serde_json::Value =
        sqlx::query_scalar("SELECT value FROM \"__site_config\" WHERE key = 'installed_apps'")
            .fetch_optional(pool)
            .await
            .ok()
            .flatten()
            .unwrap_or(serde_json::json!([]));

    let mut apps = existing_apps.as_array().cloned().unwrap_or_default();
    let has_system = apps
        .iter()
        .any(|a| a.get("name").and_then(|v| v.as_str()) == Some("system"));

    if !has_system {
        apps.insert(0, serde_json::json!({
            "name": "system",
            "title": "System",
            "icon": "settings",
            "color": "#6366f1",
            "modules": ["Core"],
            "workspace": [
                { "label": "DocType", "route": "/app/DocType", "icon": "document" },
                { "label": "User", "route": "/app/User", "icon": "users" },
                { "label": "Role", "route": "/app/Role", "icon": "shield" },
                { "label": "Report Builder", "route": "/app/report-builder", "icon": "chart" },
                { "label": "Permissions", "route": "/app/role-permission-manager", "icon": "lock" }
            ]
        }));

        sqlx::query(
            "INSERT INTO \"__site_config\" (key, value, modified) VALUES ('installed_apps', $1, NOW()) \
             ON CONFLICT (key) DO UPDATE SET value = $1, modified = NOW()",
        )
        .bind(serde_json::json!(apps))
        .execute(pool)
        .await
        .ok();

        tracing::info!("Seeded System app in installed_apps");
    }

    Ok(())
}

/// Auto-migrate database schema to match DocType metadata.
/// Creates tables if they don't exist, adds missing columns.
pub async fn migrate_doctype(pool: &PgPool, meta: &Meta) -> LoomResult<()> {
    let mut conn = pool.acquire().await?;
    migrate_doctype_in(&mut conn, meta).await
}

/// Migrate one DocType's table on `conn`. Postgres DDL is transactional, so
/// inside a transaction a failed migration leaves the schema unchanged.
pub async fn migrate_doctype_in(conn: &mut PgConnection, meta: &Meta) -> LoomResult<()> {
    for sql in plan_doctype_in(conn, meta).await? {
        tracing::debug!("migrate {}: {}", meta.name, sql);
        sqlx::query(&sql).execute(&mut *conn).await.map_err(|e| {
            LoomError::Internal(format!(
                "Migration of '{}' failed: {} ({})",
                meta.name, e, sql
            ))
        })?;
    }
    Ok(())
}

/// The statements `migrate_doctype_in` would run for `meta` against the
/// current schema: `CREATE TABLE` (and indexes) for a new DocType, `ALTER
/// TABLE ... ADD COLUMN` for new fields. Never drops anything.
pub async fn plan_doctype_in(conn: &mut PgConnection, meta: &Meta) -> LoomResult<Vec<String>> {
    let table = meta.table_name();
    if table_exists(conn, &table).await? {
        let existing = get_existing_columns(conn, &table).await?;
        let mut plan = alter_table_sql(meta, &existing);
        let indexes: Vec<String> =
            sqlx::query_scalar("SELECT indexname::TEXT FROM pg_indexes WHERE tablename = $1")
                .bind(&table)
                .fetch_all(&mut *conn)
                .await?;
        plan.extend(
            index_sql(meta)
                .into_iter()
                .filter(|(name, _)| !indexes.iter().any(|i| i == name))
                .map(|(_, sql)| sql),
        );
        Ok(plan)
    } else {
        Ok(create_table_sql(meta))
    }
}

/// `DROP TABLE` for a DocType (destructive).
pub fn drop_table_sql(meta: &Meta) -> String {
    format!("DROP TABLE IF EXISTS {}", quote_ident(&meta.table_name()))
}

/// `ALTER TABLE ... DROP COLUMN` for one field (destructive).
pub fn drop_column_sql(meta: &Meta, fieldname: &str) -> String {
    format!(
        "ALTER TABLE {} DROP COLUMN IF EXISTS {}",
        quote_ident(&meta.table_name()),
        quote_ident(fieldname)
    )
}

/// Columns of a DocType's table as they exist in the database.
pub async fn table_columns(conn: &mut PgConnection, meta: &Meta) -> LoomResult<Vec<String>> {
    get_existing_columns(conn, &meta.table_name()).await
}

/// Check if a table exists in the database.
async fn table_exists(conn: &mut PgConnection, table_name: &str) -> LoomResult<bool> {
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT FROM information_schema.tables WHERE table_name = $1 AND table_schema = current_schema())",
    )
    .bind(table_name)
    .fetch_one(&mut *conn)
    .await?;

    Ok(exists)
}

fn column_def(field: &crate::doctype::meta::DocFieldMeta, with_constraints: bool) -> String {
    let mut col_def = format!(
        "{} {}",
        quote_ident(&field.fieldname),
        field.fieldtype.sql_type()
    );
    if with_constraints && field.unique {
        col_def.push_str(" UNIQUE");
    }
    if let Some(ref default) = field.default {
        match default {
            serde_json::Value::String(s) => {
                col_def.push_str(&format!(" DEFAULT '{}'", s.replace('\'', "''")));
            }
            serde_json::Value::Number(n) => {
                col_def.push_str(&format!(" DEFAULT {}", n));
            }
            serde_json::Value::Bool(b) => {
                col_def.push_str(&format!(" DEFAULT {}", b));
            }
            _ => {}
        }
    }
    col_def
}

/// Statements that create a new table for a DocType.
fn create_table_sql(meta: &Meta) -> Vec<String> {
    let table = meta.table_name();
    let mut columns = Vec::new();

    // Standard fields
    for (name, sql_type) in STANDARD_FIELDS {
        columns.push(format!("{} {}", quote_ident(name), sql_type));
    }
    for (name, sql_type) in meta.implicit_columns() {
        columns.push(format!("{} {}", quote_ident(name), sql_type));
    }
    // DocType-specific fields
    for field in meta.data_fields() {
        if field.fieldtype.sql_type().is_empty() {
            continue;
        }
        columns.push(column_def(field, true));
    }

    let mut out = vec![format!(
        "CREATE TABLE {} ({})",
        quote_ident(&table),
        columns.join(", ")
    )];

    out.extend(index_sql(meta).into_iter().map(|(_, sql)| sql));
    out
}

/// The indexes every DocType table gets, as (name, statement): child rows
/// by parent (how they are always read), lists by `modified` (the default
/// sort), and each standard filter field.
fn index_sql(meta: &Meta) -> Vec<(String, String)> {
    let table = meta.table_name();
    let index = |suffix: &str, cols: &[&str]| {
        // Postgres truncates identifiers to 63 bytes.
        let mut name = format!("idx_{}_{}", table, suffix);
        while name.len() > 63 {
            name.pop();
        }
        let sql = format!(
            "CREATE INDEX IF NOT EXISTS {} ON {} ({})",
            quote_ident(&name),
            quote_ident(&table),
            cols.iter()
                .map(|c| quote_ident(c))
                .collect::<Vec<_>>()
                .join(", ")
        );
        (name, sql)
    };
    let mut out = Vec::new();
    if meta.is_child_table {
        out.push(index("parent", &["parent", "parentfield", "idx"]));
    } else {
        out.push(index("modified", &["modified"]));
    }
    for field in meta
        .fields
        .iter()
        .filter(|f| f.in_standard_filter && f.fieldtype.has_column())
    {
        out.push(index(&field.fieldname, &[&field.fieldname]));
    }
    out
}

/// Statements that add the columns missing from an existing table.
fn alter_table_sql(meta: &Meta, existing_columns: &[String]) -> Vec<String> {
    let table = quote_ident(&meta.table_name());
    let mut out = Vec::new();
    for (name, sql_type) in meta.implicit_columns() {
        if !existing_columns.iter().any(|c| c == name) {
            out.push(format!(
                "ALTER TABLE {} ADD COLUMN {} {}",
                table,
                quote_ident(name),
                sql_type
            ));
        }
    }
    for field in meta.data_fields() {
        if field.fieldtype.sql_type().is_empty() || existing_columns.contains(&field.fieldname) {
            continue;
        }
        out.push(format!(
            "ALTER TABLE {} ADD COLUMN {}",
            table,
            column_def(field, false)
        ));
    }
    out
}

/// Get existing column names for a table.
async fn get_existing_columns(
    conn: &mut PgConnection,
    table_name: &str,
) -> LoomResult<Vec<String>> {
    let columns: Vec<String> = sqlx::query_scalar(
        "SELECT column_name::TEXT FROM information_schema.columns WHERE table_name = $1",
    )
    .bind(table_name)
    .fetch_all(&mut *conn)
    .await?;

    Ok(columns)
}

/// Run migrations for all registered DocTypes.
pub async fn migrate_all(
    pool: &PgPool,
    registry: &crate::doctype::DocTypeRegistry,
) -> LoomResult<()> {
    let doctypes = registry.all_doctypes().await;
    for doctype_name in &doctypes {
        let meta = registry.get_meta(doctype_name).await?;
        migrate_doctype(pool, &meta).await?;
    }
    tracing::info!("Migrated {} DocTypes", doctypes.len());
    Ok(())
}
