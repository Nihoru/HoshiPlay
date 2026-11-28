use crate::models::{
    GlobalSettings, LauncherInstall, LauncherManifest, LauncherRepository, LauncherRunner,
    XXMISettings,
};
use sqlx::error::BoxDynError;
use sqlx::migrate::{
    MigrateDatabase, Migration as SqlxMigration, MigrationSource, MigrationType, Migrator,
};
use sqlx::sqlite::SqliteQueryResult;
use sqlx::types::Json;
use sqlx::{Pool, Row, SqlSafeStr, Sqlite, query};
use std::fs;
use std::future::Future;
use std::path::Path;
use std::pin::Pin;

#[derive(Debug)]
enum MigrationKind {
    Up,
}

impl From<MigrationKind> for MigrationType {
    fn from(kind: MigrationKind) -> Self {
        match kind {
            MigrationKind::Up => Self::ReversibleUp,
        }
    }
}

#[derive(Debug)]
struct Migration {
    version: i64,
    description: &'static str,
    sql: &'static str,
    kind: MigrationKind,
}

#[derive(Debug)]
struct MigrationList(Vec<Migration>);

impl MigrationSource<'static> for MigrationList {
    fn resolve(
        self,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<SqlxMigration>, BoxDynError>> + Send>> {
        Box::pin(async move {
            let mut migrations = Vec::new();
            for migration in self.0 {
                if matches!(migration.kind, MigrationKind::Up) {
                    migrations.push(SqlxMigration::new(
                        migration.version,
                        migration.description.into(),
                        migration.kind.into(),
                        migration.sql.into_sql_str(),
                        false,
                    ));
                }
            }
            Ok(migrations)
        })
    }
}

#[derive(Clone, Debug)]
pub struct Database {
    pub pool: Pool<Sqlite>,
}

impl Database {
    pub async fn connect_and_migrate(data_path: &Path) -> Result<Self, sqlx::Error> {
        let conn_url = data_path.join("storage.db");
        if !conn_url.exists() {
            fs::create_dir_all(data_path).ok();
            let path_str = conn_url.to_str().unwrap_or_default();
            if !Sqlite::database_exists(path_str).await.unwrap_or(false) {
                Sqlite::create_database(path_str).await?;
            }
        }

        // Exact migration definitions matching TwintailLauncher so existing storage.db checksums validate cleanly.
        let migrationsl = vec![
            Migration {
                version: 1,
                description: "init_repository_table",
                sql: r#"CREATE TABLE IF NOT EXISTS "repository" ("id" string PRIMARY KEY,"github_id" string);"#,
                kind: MigrationKind::Up,
            },
            Migration {
                version: 2,
                description: "init_manifest_table",
                sql: r#"CREATE TABLE IF NOT EXISTS manifest ("id" string PRIMARY KEY, "repository_id" string, "display_name" string, "filename" string, "enabled" bool, CONSTRAINT fk_manifest_repo FOREIGN KEY(repository_id) REFERENCES repository(id));"#,
                kind: MigrationKind::Up,
            },
            Migration {
                version: 6,
                description: "init_install_table",
                sql: r#"CREATE TABLE IF NOT EXISTS install ("id" TEXT PRIMARY KEY, "manifest_id" TEXT, "version" TEXT, "name" TEXT, "directory" TEXT, "runner_path" TEXT, "dxvk_path" TEXT, "runner_version" TEXT, "dxvk_version" TEXT, "game_icon" TEXT, "game_background" TEXT, "ignore_updates" bool, "skip_hash_check" bool, "use_jadeite" bool, "use_xxmi" bool, "use_fps_unlock" bool, "env_vars" TEXT, "pre_launch_command" TEXT, "launch_command" TEXT, "fps_value" TEXT, "runner_prefix_path" TEXT, "launch_args" TEXT, "audio_langs" TEXT, CONSTRAINT fk_install_manifest FOREIGN KEY(manifest_id) REFERENCES manifest(id));"#,
                kind: MigrationKind::Up,
            },
            Migration {
                version: 7,
                description: "init_settings_table",
                sql: r#"CREATE TABLE IF NOT EXISTS settings ("default_game_path" TEXT default null, "third_party_repo_updates" bool default 0 not null, "xxmi_path" TEXT default null, fps_unlock_path TEXT default null, jadeite_path TEXT default null, default_runner_prefix_path TEXT default null, "launcher_action" TEXT default null, id integer not null CONSTRAINT settings_pk primary key autoincrement, "hide_manifests" bool not null);"#,
                kind: MigrationKind::Up,
            },
            Migration {
                version: 5,
                description: "populate_settings_table",
                sql: r#"INSERT INTO settings (default_game_path, third_party_repo_updates, xxmi_path, fps_unlock_path, jadeite_path, default_runner_prefix_path, launcher_action, id, hide_manifests) values (null, false, null, null, null, null, "exit", 1, false);"#,
                kind: MigrationKind::Up,
            },
            Migration {
                version: 8,
                description: "alter_install_table_106",
                sql: r#"ALTER TABLE install ADD COLUMN use_gamemode bool DEFAULT false NOT NULL;"#,
                kind: MigrationKind::Up,
            },
            Migration {
                version: 9,
                description: "alter_settings_table_108",
                sql: r#"ALTER TABLE settings ADD COLUMN default_runner_path TEXT default null;"#,
                kind: MigrationKind::Up,
            },
            Migration {
                version: 10,
                description: "alter_settings_table_108_2",
                sql: r#"ALTER TABLE settings ADD COLUMN default_dxvk_path TEXT default null;"#,
                kind: MigrationKind::Up,
            },
            Migration {
                version: 11,
                description: "alter_install_table_108_3",
                sql: r#"ALTER TABLE install ADD COLUMN use_mangohud bool DEFAULT false NOT NULL;"#,
                kind: MigrationKind::Up,
            },
            Migration {
                version: 12,
                description: "alter_settings_table_109",
                sql: r#"UPDATE settings SET launcher_action = 'keep' WHERE id = 1;"#,
                kind: MigrationKind::Up,
            },
            Migration {
                version: 13,
                description: "alter_install_table_112_1",
                sql: r#"ALTER TABLE install ADD COLUMN mangohud_config_path TEXT default null;"#,
                kind: MigrationKind::Up,
            },
            Migration {
                version: 14,
                description: "alter_settings_table_112_2",
                sql: r#"ALTER TABLE settings ADD COLUMN default_mangohud_config_path TEXT default null;"#,
                kind: MigrationKind::Up,
            },
            Migration {
                version: 15,
                description: "alter_install_table_118_1",
                sql: r#"ALTER TABLE install ADD COLUMN shortcut_is_steam bool DEFAULT false NOT NULL;"#,
                kind: MigrationKind::Up,
            },
            Migration {
                version: 16,
                description: "alter_install_table_118_2",
                sql: r#"ALTER TABLE install ADD COLUMN shortcut_path TEXT default null;"#,
                kind: MigrationKind::Up,
            },
            Migration {
                version: 17,
                description: "init_installed_runners_table_118",
                sql: r#"CREATE TABLE IF NOT EXISTS installed_runners ("runner_path" TEXT default null, "is_installed" bool default 0 not null, "version" TEXT default null, id integer not null CONSTRAINT ir_pk primary key autoincrement);"#,
                kind: MigrationKind::Up,
            },
            Migration {
                version: 18,
                description: "alter_install_table_1113",
                sql: r#"ALTER TABLE install ADD COLUMN region_code TEXT DEFAULT 'glb_official' NOT NULL;"#,
                kind: MigrationKind::Up,
            },
            Migration {
                version: 19,
                description: "alter_install_table_1114",
                sql: r#"ALTER TABLE install ADD COLUMN xxmi_config TEXT DEFAULT '{"hunting_mode":0,"require_admin":true,"dll_init_delay":500,"close_delay":20,"show_warnings":0,"dump_shaders":false}' NOT NULL;"#,
                kind: MigrationKind::Up,
            },
            Migration {
                version: 20,
                description: "alter_settings_table_download_speed_limit",
                sql: r#"ALTER TABLE settings ADD COLUMN download_speed_limit integer DEFAULT 0 NOT NULL;"#,
                kind: MigrationKind::Up,
            },
            Migration {
                version: 22,
                description: "alter_install_table_sort_order",
                sql: r#"ALTER TABLE install ADD COLUMN sort_order INTEGER DEFAULT 0 NOT NULL;"#,
                kind: MigrationKind::Up,
            },
            Migration {
                version: 23,
                description: "alter_install_table_last_time_played",
                sql: r#"ALTER TABLE install ADD COLUMN last_played_time TEXT DEFAULT '0' NOT NULL;"#,
                kind: MigrationKind::Up,
            },
            Migration {
                version: 24,
                description: "alter_install_table_total_playtime",
                sql: r#"ALTER TABLE install ADD COLUMN total_playtime INTEGER DEFAULT 0 NOT NULL;"#,
                kind: MigrationKind::Up,
            },
            Migration {
                version: 25,
                description: "alter_install_table_allow_discord_rpc",
                sql: r#"ALTER TABLE install ADD COLUMN show_discord_rpc bool DEFAULT false NOT NULL;"#,
                kind: MigrationKind::Up,
            },
            Migration {
                version: 26,
                description: "alter_install_table_disable_system_idle",
                sql: r#"ALTER TABLE install ADD COLUMN disable_system_idle bool DEFAULT false NOT NULL;"#,
                kind: MigrationKind::Up,
            },
            Migration {
                version: 27,
                description: "alter_install_table_steam_imported",
                sql: r#"ALTER TABLE install ADD COLUMN steam_imported bool DEFAULT false NOT NULL;"#,
                kind: MigrationKind::Up,
            },
            Migration {
                version: 28,
                description: "alter_install_table_graphics_api",
                sql: r#"ALTER TABLE install ADD COLUMN graphics_api TEXT DEFAULT '' NOT NULL;"#,
                kind: MigrationKind::Up,
            },
            Migration {
                version: 29,
                description: "alter_settings_table_hide_app_to_tray210",
                sql: r#"ALTER TABLE settings ADD COLUMN hide_app_to_tray bool DEFAULT false NOT NULL;"#,
                kind: MigrationKind::Up,
            },
            Migration {
                version: 30,
                description: "alter_settings_table_app_lang",
                sql: r#"ALTER TABLE settings ADD COLUMN app_lang TEXT DEFAULT 'en_US' NOT NULL;"#,
                kind: MigrationKind::Up,
            },
            Migration {
                version: 31,
                description: "alter_install_table_use_jadeite_remove",
                sql: r#"ALTER TABLE install DROP COLUMN use_jadeite;"#,
                kind: MigrationKind::Up,
            },
            Migration {
                version: 32,
                description: "alter_settings_table_jadeite_path_remove",
                sql: r#"ALTER TABLE settings DROP COLUMN jadeite_path;"#,
                kind: MigrationKind::Up,
            },
            Migration {
                version: 33,
                description: "alter_install_table_use_gamescope",
                sql: r#"ALTER TABLE install ADD COLUMN use_gamescope bool DEFAULT false NOT NULL;"#,
                kind: MigrationKind::Up,
            },
            Migration {
                version: 34,
                description: "alter_install_table_gamescope_args",
                sql: r#"ALTER TABLE install ADD COLUMN gamescope_args TEXT DEFAULT '' NOT NULL;"#,
                kind: MigrationKind::Up,
            },
            Migration {
                version: 35,
                description: "alter_install_table_custom_exe",
                sql: r#"ALTER TABLE install ADD COLUMN custom_exe TEXT DEFAULT '' NOT NULL;"#,
                kind: MigrationKind::Up,
            },
        ];

        let pool = Pool::<Sqlite>::connect(conn_url.to_str().unwrap_or_default()).await?;
        let migrator = Migrator::new(MigrationList(migrationsl)).await?;
        migrator.run(&pool).await?;

        Ok(Self { pool })
    }

    pub async fn close(&self) {
        self.pool.close().await;
    }

    // === SETTINGS ===

    pub async fn get_settings(&self) -> Option<GlobalSettings> {
        let rows = query("SELECT * FROM settings WHERE id = 1")
            .fetch_all(&self.pool)
            .await
            .ok()?;
        let row = rows.first()?;
        Some(GlobalSettings {
            default_game_path: row.try_get("default_game_path").unwrap_or_default(),
            xxmi_path: row.try_get("xxmi_path").unwrap_or_default(),
            fps_unlock_path: row.try_get("fps_unlock_path").unwrap_or_default(),
            third_party_repo_updates: row.try_get("third_party_repo_updates").unwrap_or(0),
            default_runner_prefix_path: row
                .try_get("default_runner_prefix_path")
                .unwrap_or_default(),
            download_speed_limit: row.try_get("download_speed_limit").unwrap_or(0),
            launcher_action: row.try_get("launcher_action").unwrap_or_else(|_| "keep".to_string()),
            hide_manifests: row.try_get("hide_manifests").unwrap_or(false),
            default_runner_path: row.try_get("default_runner_path").unwrap_or_default(),
            default_dxvk_path: row.try_get("default_dxvk_path").unwrap_or_default(),
            default_mangohud_config_path: row
                .try_get("default_mangohud_config_path")
                .unwrap_or_default(),
            hide_app_to_tray: row.try_get("hide_app_to_tray").unwrap_or(false),
            app_lang: row.try_get("app_lang").unwrap_or_else(|_| "en_US".to_string()),
        })
    }

    pub async fn update_settings_bool(&self, col: &str, enabled: bool) {
        let sql = match col {
            "third_party_repo_updates" => {
                "UPDATE settings SET 'third_party_repo_updates' = $1 WHERE id = 1"
            }
            "hide_manifests" => "UPDATE settings SET 'hide_manifests' = $1 WHERE id = 1",
            "hide_app_to_tray" => "UPDATE settings SET 'hide_app_to_tray' = $1 WHERE id = 1",
            _ => return,
        };
        let _ = query(sql).bind(enabled).execute(&self.pool).await;
    }

    pub async fn update_settings_string(&self, col: &str, val: &str) {
        let sql = match col {
            "default_game_path" => "UPDATE settings SET 'default_game_path' = $1 WHERE id = 1",
            "xxmi_path" => "UPDATE settings SET 'xxmi_path' = $1 WHERE id = 1",
            "fps_unlock_path" => "UPDATE settings SET 'fps_unlock_path' = $1 WHERE id = 1",
            "default_runner_prefix_path" => {
                "UPDATE settings SET 'default_runner_prefix_path' = $1 WHERE id = 1"
            }
            "default_runner_path" => "UPDATE settings SET 'default_runner_path' = $1 WHERE id = 1",
            "default_dxvk_path" => "UPDATE settings SET 'default_dxvk_path' = $1 WHERE id = 1",
            "default_mangohud_config_path" => {
                "UPDATE settings SET 'default_mangohud_config_path' = $1 WHERE id = 1"
            }
            "launcher_action" => "UPDATE settings SET 'launcher_action' = $1 WHERE id = 1",
            "app_lang" => "UPDATE settings SET 'app_lang' = $1 WHERE id = 1",
            _ => return,
        };
        let _ = query(sql).bind(val).execute(&self.pool).await;
    }

    pub async fn update_settings_download_speed_limit(&self, limit_kb_per_sec: i64) {
        let _ = query("UPDATE settings SET 'download_speed_limit' = $1 WHERE id = 1")
            .bind(limit_kb_per_sec)
            .execute(&self.pool)
            .await;
    }

    // === REPOSITORIES ===

    pub async fn create_repository(
        &self,
        id: &str,
        github_id: &str,
    ) -> Result<bool, sqlx::Error> {
        let res = query("INSERT INTO repository(id, github_id) VALUES ($1, $2)")
            .bind(id)
            .bind(github_id)
            .execute(&self.pool)
            .await?;
        Ok(res.rows_affected() >= 1)
    }

    pub async fn delete_repository_by_id(&self, id: &str) -> Result<bool, sqlx::Error> {
        // Remove manifests belonging to repository first to satisfy FK constraint cleanly
        let _ = query("DELETE FROM manifest WHERE repository_id = $1")
            .bind(id)
            .execute(&self.pool)
            .await;
        let res = query("DELETE FROM repository WHERE id = $1")
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(res.rows_affected() >= 1)
    }

    pub async fn get_repository_info_by_id(&self, id: &str) -> Option<LauncherRepository> {
        let rows = query("SELECT * FROM repository WHERE id = $1")
            .bind(id)
            .fetch_all(&self.pool)
            .await
            .ok()?;
        let row = rows.first()?;
        Some(LauncherRepository {
            id: row.get("id"),
            github_id: row.get("github_id"),
        })
    }

    pub async fn get_repository_info_by_github_id(
        &self,
        github_id: &str,
    ) -> Option<LauncherRepository> {
        let rows = query("SELECT * FROM repository WHERE github_id = $1")
            .bind(github_id)
            .fetch_all(&self.pool)
            .await
            .ok()?;
        let row = rows.first()?;
        Some(LauncherRepository {
            id: row.get("id"),
            github_id: row.get("github_id"),
        })
    }

    pub async fn get_repositories(&self) -> Vec<LauncherRepository> {
        let rows = query("SELECT * FROM repository")
            .fetch_all(&self.pool)
            .await
            .unwrap_or_default();
        rows.into_iter()
            .map(|r| LauncherRepository {
                id: r.get("id"),
                github_id: r.get("github_id"),
            })
            .collect()
    }

    // === MANIFESTS ===

    pub async fn create_manifest(
        &self,
        id: &str,
        repository_id: &str,
        display_name: &str,
        filename: &str,
        enabled: bool,
    ) -> Result<bool, sqlx::Error> {
        let res = query(
            "INSERT INTO manifest(id, repository_id, display_name, filename, enabled) VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(id)
        .bind(repository_id)
        .bind(display_name)
        .bind(filename)
        .bind(enabled)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected() >= 1)
    }

    pub async fn delete_manifest_by_id(&self, id: &str) -> Result<bool, sqlx::Error> {
        let res = query("DELETE FROM manifest WHERE id = $1")
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(res.rows_affected() >= 1)
    }

    pub async fn get_manifest_info_by_id(&self, id: &str) -> Option<LauncherManifest> {
        let rows = query("SELECT * FROM manifest WHERE id = $1")
            .bind(id)
            .fetch_all(&self.pool)
            .await
            .ok()?;
        let r = rows.first()?;
        Some(LauncherManifest {
            id: r.get("id"),
            repository_id: r.get("repository_id"),
            display_name: r.get("display_name"),
            filename: r.get("filename"),
            enabled: r.get("enabled"),
        })
    }

    pub async fn get_manifest_info_by_filename(&self, filename: &str) -> Option<LauncherManifest> {
        let rows = query("SELECT * FROM manifest WHERE filename = $1")
            .bind(filename)
            .fetch_all(&self.pool)
            .await
            .ok()?;
        let r = rows.first()?;
        Some(LauncherManifest {
            id: r.get("id"),
            repository_id: r.get("repository_id"),
            display_name: r.get("display_name"),
            filename: r.get("filename"),
            enabled: r.get("enabled"),
        })
    }

    pub async fn get_manifests_by_repository_id(
        &self,
        repository_id: &str,
    ) -> Vec<LauncherManifest> {
        let rows = query("SELECT * FROM manifest WHERE repository_id = $1")
            .bind(repository_id)
            .fetch_all(&self.pool)
            .await
            .unwrap_or_default();
        rows.into_iter()
            .map(|r| LauncherManifest {
                id: r.get("id"),
                repository_id: r.get("repository_id"),
                display_name: r.get("display_name"),
                filename: r.get("filename"),
                enabled: r.get("enabled"),
            })
            .collect()
    }

    pub async fn update_manifest_enabled_by_id(&self, id: &str, enabled: bool) {
        let _ = query("UPDATE manifest SET 'enabled' = $1 WHERE id = $2")
            .bind(enabled)
            .bind(id)
            .execute(&self.pool)
            .await;
    }

    // === INSTALLS ===

    fn row_to_install(r: &sqlx::sqlite::SqliteRow) -> LauncherInstall {
        LauncherInstall {
            id: r.get("id"),
            manifest_id: r.get("manifest_id"),
            version: r.get("version"),
            audio_langs: r.try_get("audio_langs").unwrap_or_default(),
            name: r.get("name"),
            directory: r.get("directory"),
            runner_path: r.get("runner_path"),
            dxvk_path: r.get("dxvk_path"),
            runner_version: r.get("runner_version"),
            dxvk_version: r.get("dxvk_version"),
            game_icon: r.get("game_icon"),
            game_background: r.get("game_background"),
            ignore_updates: r.get("ignore_updates"),
            skip_hash_check: r.get("skip_hash_check"),
            use_xxmi: r.get("use_xxmi"),
            use_fps_unlock: r.get("use_fps_unlock"),
            env_vars: r.get("env_vars"),
            pre_launch_command: r.get("pre_launch_command"),
            launch_command: r.get("launch_command"),
            fps_value: r.get("fps_value"),
            runner_prefix: r.get("runner_prefix_path"),
            launch_args: r.get("launch_args"),
            use_gamemode: r.get("use_gamemode"),
            use_mangohud: r.get("use_mangohud"),
            mangohud_config_path: r.try_get("mangohud_config_path").unwrap_or_default(),
            shortcut_is_steam: r.get("shortcut_is_steam"),
            shortcut_path: r.try_get("shortcut_path").unwrap_or_default(),
            region_code: r.get("region_code"),
            xxmi_config: r.get("xxmi_config"),
            sort_order: r.get("sort_order"),
            last_played_time: r.get("last_played_time"),
            total_playtime: r.get("total_playtime"),
            show_discord_rpc: r.get("show_discord_rpc"),
            disable_system_idle: r.get("disable_system_idle"),
            steam_imported: r.get("steam_imported"),
            graphics_api: r.get("graphics_api"),
            use_gamescope: r.get("use_gamescope"),
            gamescope_args: r.get("gamescope_args"),
            custom_exe: r.try_get("custom_exe").unwrap_or_default(),
        }
    }

    pub async fn ensure_custom_manifest_row(&self) -> Result<(), sqlx::Error> {
        query("INSERT OR IGNORE INTO repository(id, github_id) VALUES ($1, $2)")
            .bind(crate::models::CUSTOM_REPO_ID)
            .bind("__local__/custom")
            .execute(&self.pool)
            .await?;
        query("INSERT OR IGNORE INTO manifest(id, repository_id, display_name, filename, enabled) VALUES ($1, $2, $3, $4, $5)")
            .bind(crate::models::CUSTOM_MANIFEST_ID)
            .bind(crate::models::CUSTOM_REPO_ID)
            .bind("Custom Games")
            .bind("__custom__.json")
            .bind(false)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn create_custom_installation(
        &self,
        id: &str,
        name: &str,
        version: &str,
        directory: &str,
        custom_exe: &str,
        runner_path: &str,
        runner_version: &str,
        runner_prefix_path: &str,
        game_icon: &str,
        game_background: &str,
        launch_args: &str,
    ) -> Result<bool, sqlx::Error> {
        self.ensure_custom_manifest_row().await?;
        let max_order: i32 = query("SELECT COALESCE(MAX(sort_order), -1) as max_order FROM install")
            .fetch_one(&self.pool)
            .await?
            .get("max_order");
        let next_order = max_order + 1;

        let res: SqliteQueryResult = query(
            "INSERT INTO install(id, manifest_id, version, name, directory, runner_path, dxvk_path, runner_version, dxvk_version, game_icon, game_background, ignore_updates, skip_hash_check, use_xxmi, use_fps_unlock, env_vars, pre_launch_command, launch_command, fps_value, runner_prefix_path, launch_args, audio_langs, use_gamemode, use_mangohud, mangohud_config_path, region_code, xxmi_config, sort_order, steam_imported, graphics_api, custom_exe) VALUES ($1, $2, $3, $4, $5, $6, '', $7, '', $8, $9, 1, 1, 0, 0, '', '', '', '', $10, $11, '', 0, 0, '', '', $12, $13, 0, '', $14)",
        )
        .bind(id)
        .bind(crate::models::CUSTOM_MANIFEST_ID)
        .bind(version)
        .bind(name)
        .bind(directory)
        .bind(runner_path)
        .bind(runner_version)
        .bind(game_icon)
        .bind(game_background)
        .bind(runner_prefix_path)
        .bind(launch_args)
        .bind(Json(XXMISettings::default()))
        .bind(next_order)
        .bind(custom_exe)
        .execute(&self.pool)
        .await?;

        Ok(res.rows_affected() >= 1)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn create_installation(
        &self,
        id: &str,
        manifest_id: &str,
        version: &str,
        audio_langs: &str,
        name: &str,
        directory: &str,
        runner_path: &str,
        dxvk_path: &str,
        runner_version: &str,
        dxvk_version: &str,
        game_icon: &str,
        game_background: &str,
        ignore_updates: bool,
        skip_hash_check: bool,
        use_xxmi: bool,
        use_fps_unlock: bool,
        env_vars: &str,
        pre_launch_command: &str,
        launch_command: &str,
        fps_value: &str,
        runner_prefix_path: &str,
        launch_args: &str,
        use_gamemode: bool,
        use_mangohud: bool,
        mangohud_config_path: &str,
        region_code: &str,
        steam_import: bool,
        graphics_api: &str,
        xxmi_config: Json<XXMISettings>,
    ) -> Result<bool, sqlx::Error> {
        let max_order: i32 = query("SELECT COALESCE(MAX(sort_order), -1) as max_order FROM install")
            .fetch_one(&self.pool)
            .await?
            .get("max_order");
        let next_order = max_order + 1;

        let res: SqliteQueryResult = query(
            "INSERT INTO install(id, manifest_id, version, name, directory, runner_path, dxvk_path, runner_version, dxvk_version, game_icon, game_background, ignore_updates, skip_hash_check, use_xxmi, use_fps_unlock, env_vars, pre_launch_command, launch_command, fps_value, runner_prefix_path, launch_args, audio_langs, use_gamemode, use_mangohud, mangohud_config_path, region_code, xxmi_config, sort_order, steam_imported, graphics_api) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19, $20, $21, $22, $23, $24, $25, $26, $27, $28, $29, $30)",
        )
        .bind(id)
        .bind(manifest_id)
        .bind(version)
        .bind(name)
        .bind(directory)
        .bind(runner_path)
        .bind(dxvk_path)
        .bind(runner_version)
        .bind(dxvk_version)
        .bind(game_icon)
        .bind(game_background)
        .bind(ignore_updates)
        .bind(skip_hash_check)
        .bind(use_xxmi)
        .bind(use_fps_unlock)
        .bind(env_vars)
        .bind(pre_launch_command)
        .bind(launch_command)
        .bind(fps_value)
        .bind(runner_prefix_path)
        .bind(launch_args)
        .bind(audio_langs)
        .bind(use_gamemode)
        .bind(use_mangohud)
        .bind(mangohud_config_path)
        .bind(region_code)
        .bind(xxmi_config)
        .bind(next_order)
        .bind(steam_import)
        .bind(graphics_api)
        .execute(&self.pool)
        .await?;

        Ok(res.rows_affected() >= 1)
    }

    pub async fn delete_installation_by_id(&self, id: &str) -> Result<bool, sqlx::Error> {
        let res = query("DELETE FROM install WHERE id = $1")
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(res.rows_affected() >= 1)
    }

    pub async fn get_install_info_by_id(&self, id: &str) -> Option<LauncherInstall> {
        let rows = query("SELECT * FROM install WHERE id = $1")
            .bind(id)
            .fetch_all(&self.pool)
            .await
            .ok()?;
        rows.first().map(Self::row_to_install)
    }

    pub async fn get_installs_by_manifest_id(&self, manifest_id: &str) -> Vec<LauncherInstall> {
        let rows = query("SELECT * FROM install WHERE manifest_id = $1")
            .bind(manifest_id)
            .fetch_all(&self.pool)
            .await
            .unwrap_or_default();
        rows.iter().map(Self::row_to_install).collect()
    }

    pub async fn get_installs(&self) -> Vec<LauncherInstall> {
        let rows = query("SELECT * FROM install ORDER BY sort_order ASC")
            .fetch_all(&self.pool)
            .await
            .unwrap_or_default();
        rows.iter().map(Self::row_to_install).collect()
    }

    pub async fn update_installs_order(&self, order_updates: &[(String, i32)]) {
        for (id, sort_order) in order_updates {
            let _ = query("UPDATE install SET sort_order = $1 WHERE id = $2")
                .bind(*sort_order)
                .bind(id)
                .execute(&self.pool)
                .await;
        }
    }

    pub async fn update_install_string(&self, id: &str, col: &str, val: &str) {
        let sql = match col {
            "name" => "UPDATE install SET 'name' = $1 WHERE id = $2",
            "directory" => "UPDATE install SET 'directory' = $1 WHERE id = $2",
            "game_icon" => "UPDATE install SET 'game_icon' = $1 WHERE id = $2",
            "game_background" => "UPDATE install SET 'game_background' = $1 WHERE id = $2",
            "custom_exe" => "UPDATE install SET 'custom_exe' = $1 WHERE id = $2",
            "runner_path" => "UPDATE install SET 'runner_path' = $1 WHERE id = $2",
            "dxvk_path" => "UPDATE install SET 'dxvk_path' = $1 WHERE id = $2",
            "fps_value" => "UPDATE install SET 'fps_value' = $1 WHERE id = $2",
            "graphics_api" => "UPDATE install SET 'graphics_api' = $1 WHERE id = $2",
            "env_vars" => "UPDATE install SET 'env_vars' = $1 WHERE id = $2",
            "pre_launch_command" => "UPDATE install SET 'pre_launch_command' = $1 WHERE id = $2",
            "launch_command" => "UPDATE install SET 'launch_command' = $1 WHERE id = $2",
            "runner_prefix_path" => "UPDATE install SET 'runner_prefix_path' = $1 WHERE id = $2",
            "launch_args" => "UPDATE install SET 'launch_args' = $1 WHERE id = $2",
            "runner_version" => "UPDATE install SET 'runner_version' = $1 WHERE id = $2",
            "dxvk_version" => "UPDATE install SET 'dxvk_version' = $1 WHERE id = $2",
            "mangohud_config_path" => "UPDATE install SET 'mangohud_config_path' = $1 WHERE id = $2",
            "shortcut_path" => "UPDATE install SET 'shortcut_path' = $1 WHERE id = $2",
            "last_played_time" => "UPDATE install SET 'last_played_time' = $1 WHERE id = $2",
            "gamescope_args" => "UPDATE install SET 'gamescope_args' = $1 WHERE id = $2",
            _ => return,
        };
        let _ = query(sql).bind(val).bind(id).execute(&self.pool).await;
    }

    pub async fn update_install_bool(&self, id: &str, col: &str, enabled: bool) {
        let sql = match col {
            "ignore_updates" => "UPDATE install SET 'ignore_updates' = $1 WHERE id = $2",
            "skip_hash_check" => "UPDATE install SET 'skip_hash_check' = $1 WHERE id = $2",
            "use_xxmi" => "UPDATE install SET 'use_xxmi' = $1 WHERE id = $2",
            "use_fps_unlock" => "UPDATE install SET 'use_fps_unlock' = $1 WHERE id = $2",
            "use_gamemode" => "UPDATE install SET 'use_gamemode' = $1 WHERE id = $2",
            "use_mangohud" => "UPDATE install SET 'use_mangohud' = $1 WHERE id = $2",
            "shortcut_is_steam" => "UPDATE install SET 'shortcut_is_steam' = $1 WHERE id = $2",
            "show_discord_rpc" => "UPDATE install SET 'show_discord_rpc' = $1 WHERE id = $2",
            "disable_system_idle" => "UPDATE install SET 'disable_system_idle' = $1 WHERE id = $2",
            "use_gamescope" => "UPDATE install SET 'use_gamescope' = $1 WHERE id = $2",
            _ => return,
        };
        let _ = query(sql).bind(enabled).bind(id).execute(&self.pool).await;
    }

    pub async fn update_install_total_playtime(&self, id: &str, total_playtime: i64) {
        let _ = query("UPDATE install SET 'total_playtime' = $1 WHERE id = $2")
            .bind(total_playtime)
            .bind(id)
            .execute(&self.pool)
            .await;
    }

    pub async fn update_install_xxmi_config(&self, id: &str, cfg: Json<XXMISettings>) {
        let _ = query("UPDATE install SET 'xxmi_config' = $1 WHERE id = $2")
            .bind(cfg)
            .bind(id)
            .execute(&self.pool)
            .await;
    }

    pub async fn update_install_after_update_by_id(
        &self,
        id: &str,
        name: &str,
        icon: &str,
        background: &str,
        version: &str,
    ) {
        let _ = query(
            "UPDATE install SET 'name' = $1, 'game_icon' = $2, 'game_background' = $3, 'version' = $4 WHERE id = $5",
        )
        .bind(name)
        .bind(icon)
        .bind(background)
        .bind(version)
        .bind(id)
        .execute(&self.pool)
        .await;
    }

    // === INSTALLED RUNNERS ===

    pub async fn get_installed_runners(&self) -> Vec<LauncherRunner> {
        let rows = query("SELECT * FROM installed_runners")
            .fetch_all(&self.pool)
            .await
            .unwrap_or_default();
        rows.into_iter()
            .map(|r| {
                let ver: String = r.get("version");
                LauncherRunner {
                    id: r.get("id"),
                    runner_path: r.get("runner_path"),
                    is_installed: r.get("is_installed"),
                    version: ver.clone(),
                    value: ver.clone(),
                    name: ver,
                }
            })
            .collect()
    }

    pub async fn create_installed_runner(
        &self,
        version: &str,
        is_installed: bool,
        runner_path: &str,
    ) -> Result<bool, sqlx::Error> {
        let res = query(
            "INSERT INTO installed_runners(runner_path, is_installed, version, id) VALUES ($1, $2, $3, null)",
        )
        .bind(runner_path)
        .bind(is_installed)
        .bind(version)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected() >= 1)
    }

    pub async fn get_installed_runner_info_by_version(&self, version: &str) -> Option<LauncherRunner> {
        let rows = query("SELECT * FROM installed_runners WHERE version = $1")
            .bind(version)
            .fetch_all(&self.pool)
            .await
            .ok()?;
        let r = rows.first()?;
        let ver: String = r.get("version");
        Some(LauncherRunner {
            id: r.get("id"),
            runner_path: r.get("runner_path"),
            is_installed: r.get("is_installed"),
            version: ver.clone(),
            value: ver.clone(),
            name: ver,
        })
    }

    pub async fn update_installed_runner_is_installed_by_version(
        &self,
        version: &str,
        is_installed: bool,
    ) {
        let _ = query("UPDATE installed_runners SET 'is_installed' = $1 WHERE version = $2")
            .bind(is_installed)
            .bind(version)
            .execute(&self.pool)
            .await;
    }
}
