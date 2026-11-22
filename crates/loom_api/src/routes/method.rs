use axum::{
    extract::{Extension, Path, State},
    http::StatusCode,
    Json,
};
use rhai::{Dynamic, Scope};
use serde_json::{json, Value};

use loom_core::context::RequestContext;
use loom_core::host::HostEnv;
use loom_core::script::runtime::limited_engine;
use loom_core::script::{register_db_api, run_with_db, ScriptIdentity, ScriptTrust};

use crate::server::AppState;

/// POST /api/method/:path — call a whitelisted Rhai/WASM method.
/// The path maps to a script file: e.g., `my_app.get_leave_balance`
/// → `apps/my_app/api/get_leave_balance.rhai`
pub async fn call_method(
    State(state): State<AppState>,
    Extension(ctx): Extension<RequestContext>,
    Path(path): Path<String>,
    Json(params): Json<Value>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    tracing::info!("Method call: {}", path);

    // Parse path: "app_name.method_name" or just "method_name"
    let (app_name, method_name) = match path.split_once('.') {
        Some((app, method)) => (app.to_string(), method.to_string()),
        None => {
            return Err((
                StatusCode::BAD_REQUEST,
                Json(json!({"error": "Method path must be in format 'app.method_name'"})),
            ));
        }
    };

    if !is_plain_name(&app_name) || !is_plain_name(&method_name) {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "App and method names may only contain a-z, 0-9 and _"})),
        ));
    }

    // Look for the script file
    let script_path = format!("apps/{}/api/{}.rhai", app_name, method_name);
    let source = std::fs::read_to_string(&script_path).map_err(|_| {
        (
            StatusCode::NOT_FOUND,
            Json(json!({"error": format!("Method '{}' not found", path)})),
        )
    })?;

    let ast = loom_core::script::create_engine()
        .compile(&source)
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({"error": format!("Script compile error: {}", e)})),
            )
        })?;

    // Check that the script has a `main` function
    if !ast.iter_functions().any(|f| f.name == "main") {
        return Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"error": "Method script must define a main(params, loom) function"})),
        ));
    }

    // Convert params to Dynamic
    let params_dynamic = loom_core::script::convert::json_to_dynamic(&params);

    // Method scripts are app files on disk, so they are trusted; they still
    // run as the calling user, inside one transaction.
    let limits = state.hook_runner.limits();
    let env = HostEnv {
        ctx: &ctx,
        hooks: state.hook_runner.as_ref(),
        trust: ScriptTrust::App,
        limits,
    };
    let who = ScriptIdentity {
        user: ctx.user.clone(),
        roles: ctx.roles.clone(),
        trust: ScriptTrust::App,
        allow_sql: limits.allow_sql,
    };

    let mut tx = state.pool.begin().await.map_err(|e| {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"error": format!("Database unavailable: {}", e)})),
        )
    })?;
    let result = run_with_db(&mut tx, &env, move |client, cancelled| {
        let mut engine = limited_engine(&limits, cancelled);
        loom_core::script::api::register_loom_api(&mut engine);
        let mut scope = Scope::new();
        scope.push("__loom_user", who.user.clone());
        scope.push("__loom_roles", who.roles.clone());
        register_db_api(&mut engine, client, who);
        let loom_map = Dynamic::from(rhai::Map::new());
        let returned =
            engine.call_fn::<Dynamic>(&mut scope, &ast, "main", (params_dynamic, loom_map))?;
        Ok(loom_core::script::convert::dynamic_to_json(&returned))
    })
    .await;

    match result {
        Ok(result_val) => {
            tx.commit().await.map_err(|e| {
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({"error": e.to_string()})),
                )
            })?;
            Ok(Json(json!({ "message": result_val })))
        }
        Err(e) => {
            let status = match e {
                loom_core::LoomError::Validation(_) => StatusCode::BAD_REQUEST,
                loom_core::LoomError::PermissionDenied(_)
                | loom_core::LoomError::NotGranted { .. } => StatusCode::FORBIDDEN,
                _ => StatusCode::INTERNAL_SERVER_ERROR,
            };
            Err((status, Json(json!({"error": e.to_string()}))))
        }
    }
}

fn is_plain_name(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}
