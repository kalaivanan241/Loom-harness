//! The agent loop: send the conversation to the model, run the tools it
//! asks for as the signed-in user, repeat until it answers — within the
//! session's limits — and log everything.

use serde::Serialize;
use serde_json::{json, Value};
use sqlx::PgPool;
use tokio::sync::mpsc::{unbounded_channel, UnboundedSender};

use loom_core::ai::{self, ToolEnv};
use loom_core::context::RequestContext;

use super::provider::{Block, LlmRequest, Message, Role, ToolDef};
use super::{Assistant, PROMPT_VERSION, SYSTEM_PROMPT};

/// What the client sees while a message is processed.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AgentEvent {
    Text {
        delta: String,
    },
    ToolCall {
        id: String,
        name: String,
        input: Value,
    },
    ToolResult {
        id: String,
        name: String,
        ok: bool,
        result: Value,
    },
    Changeset {
        name: String,
    },
    Usage {
        input_tokens: i64,
        output_tokens: i64,
        cost_usd: f64,
        tool_calls: i32,
    },
    Applied {
        changeset: String,
        route: Option<String>,
    },
    Error {
        message: String,
    },
    Done,
}

/// Tool results larger than this are truncated before going to the model.
const MAX_RESULT_CHARS: usize = 24_000;

pub async fn create_session(
    pool: &PgPool,
    user: &str,
    title: &str,
    model: &str,
) -> sqlx::Result<String> {
    let id = uuid::Uuid::new_v4().simple().to_string();
    sqlx::query(
        "INSERT INTO \"__ai_session\" (id, user_email, title, model, prompt_version) VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(&id)
    .bind(user)
    .bind(if title.trim().is_empty() { UNTITLED } else { title })
    .bind(model)
    .bind(PROMPT_VERSION)
    .execute(pool)
    .await?;
    Ok(id)
}

/// Which conversations to list.
#[derive(Debug, Default, Clone)]
pub struct SessionFilter {
    /// Only this person's; `None` for everyone's (System Managers).
    pub owner: Option<String>,
    /// Words in the title or the messages.
    pub search: Option<String>,
    /// Archived ones instead of the others.
    pub archived: bool,
    pub limit: i64,
}

/// A conversation as the history shows it: its title, owner, first
/// message, the changesets it proposed (with their status now), usage,
/// and whether a message is being worked on.
const SESSION_ROW: &str = "jsonb_build_object(\
    'id', s.id, 'title', s.title, 'owner', s.user_email, 'created', s.created, 'modified', s.modified, \
    'archived', s.archived, 'working', s.working_since IS NOT NULL AND s.working_since > NOW() - INTERVAL '30 minutes', \
    'last_error', s.last_error, 'model', s.model, \
    'input_tokens', s.input_tokens, 'output_tokens', s.output_tokens, \
    'cost_usd', s.cost_usd::float8, 'tool_calls', s.tool_calls, \
    'preview', (SELECT m.content->0->>'text' FROM \"__ai_message\" m \
                WHERE m.session_id = s.id AND m.role = 'user' AND m.content->0->>'type' = 'text' ORDER BY m.seq LIMIT 1), \
    'changesets', COALESCE((SELECT jsonb_agg(jsonb_build_object('name', c.id, 'title', c.title, 'status', c.status) ORDER BY c.creation) \
                FROM \"changeset\" c WHERE c.session = s.id), '[]'::jsonb))";

/// Plugin Studio's agent keeps its conversations here too; they belong to
/// their Studio session, not the App builder's history.
const NOT_STUDIO: &str =
    "s.id NOT IN (SELECT ai_session FROM \"__studio_session\" WHERE ai_session IS NOT NULL)";

pub async fn list_sessions(pool: &PgPool, filter: &SessionFilter) -> sqlx::Result<Vec<Value>> {
    let search = filter
        .search
        .as_deref()
        .map(str::trim)
        .filter(|q| !q.is_empty())
        .map(|q| {
            format!(
                "%{}%",
                q.replace('\\', "\\\\")
                    .replace('%', "\\%")
                    .replace('_', "\\_")
            )
        });
    sqlx::query_scalar(&format!(
        "SELECT {SESSION_ROW} FROM \"__ai_session\" s \
         WHERE ($1::text IS NULL OR s.user_email = $1) AND s.archived = $2 AND {NOT_STUDIO} \
         AND ($3::text IS NULL OR s.title ILIKE $3 OR EXISTS (SELECT 1 FROM \"__ai_message\" m \
              WHERE m.session_id = s.id AND m.content::text ILIKE $3)) \
         ORDER BY s.modified DESC LIMIT $4"
    ))
    .bind(&filter.owner)
    .bind(filter.archived)
    .bind(search)
    .bind(filter.limit.clamp(1, 200))
    .fetch_all(pool)
    .await
}

/// One conversation's history row, or `None` if it does not exist.
pub async fn session_row(pool: &PgPool, id: &str) -> sqlx::Result<Option<Value>> {
    sqlx::query_scalar(&format!(
        "SELECT {SESSION_ROW} FROM \"__ai_session\" s WHERE s.id = $1"
    ))
    .bind(id)
    .fetch_optional(pool)
    .await
}

/// The conversation's messages, each with when it was sent.
pub async fn stored_messages(pool: &PgPool, id: &str) -> sqlx::Result<Vec<Value>> {
    sqlx::query_scalar(
        "SELECT jsonb_build_object('role', role, 'content', content, 'created', created) \
         FROM \"__ai_message\" WHERE session_id = $1 ORDER BY seq",
    )
    .bind(id)
    .fetch_all(pool)
    .await
}

/// Rename or (un)archive a conversation.
pub async fn update_session(
    pool: &PgPool,
    id: &str,
    title: Option<&str>,
    archived: Option<bool>,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE \"__ai_session\" SET title = COALESCE($2, title), archived = COALESCE($3, archived) WHERE id = $1",
    )
    .bind(id)
    .bind(title)
    .bind(archived)
    .execute(pool)
    .await?;
    Ok(())
}

/// Mark the conversation as working on a message. `false` when it already
/// is: one message at a time, so their turns don't interleave. A mark older
/// than 30 minutes (a server that stopped mid-run) doesn't count.
pub async fn begin_work(pool: &PgPool, id: &str) -> sqlx::Result<bool> {
    let done = sqlx::query(
        "UPDATE \"__ai_session\" SET working_since = NOW(), last_error = NULL, modified = NOW() \
         WHERE id = $1 AND (working_since IS NULL OR working_since <= NOW() - INTERVAL '30 minutes')",
    )
    .bind(id)
    .execute(pool)
    .await?;
    Ok(done.rows_affected() == 1)
}

/// The message is done, with the error that stopped it, if one did.
pub async fn end_work(pool: &PgPool, id: &str, error: Option<&str>) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE \"__ai_session\" SET working_since = NULL, last_error = $2, modified = NOW() WHERE id = $1",
    )
    .bind(id)
    .bind(error)
    .execute(pool)
    .await?;
    Ok(())
}

/// A title from the conversation's first message: its first line, cut at a
/// word near 60 characters.
pub fn title_from(text: &str) -> String {
    let line = text
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or_default();
    let words = line.split_whitespace().collect::<Vec<_>>().join(" ");
    if words.chars().count() <= 60 {
        return words;
    }
    let cut: String = words.chars().take(60).collect();
    let cut = match cut.rfind(' ') {
        Some(i) if i > 30 => &cut[..i],
        _ => &cut[..],
    };
    format!(
        "{}…",
        cut.trim_end_matches(|c: char| c.is_ascii_punctuation() || c == ' ')
    )
}

/// The title a conversation has until its first message names it.
pub const UNTITLED: &str = "New conversation";

/// The session's owner, or `None` if it does not exist.
pub async fn session_owner(pool: &PgPool, id: &str) -> sqlx::Result<Option<String>> {
    sqlx::query_scalar("SELECT user_email FROM \"__ai_session\" WHERE id = $1")
        .bind(id)
        .fetch_optional(pool)
        .await
}

pub async fn messages(pool: &PgPool, id: &str) -> sqlx::Result<Vec<Message>> {
    let rows: Vec<Value> = sqlx::query_scalar(
        "SELECT jsonb_build_object('role', role, 'content', content) FROM \"__ai_message\" WHERE session_id = $1 ORDER BY seq",
    )
    .bind(id)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .filter_map(|v| serde_json::from_value(v).ok())
        .collect())
}

async fn append(pool: &PgPool, session: &str, msg: &Message) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO \"__ai_message\" (session_id, seq, role, content) \
         VALUES ($1, COALESCE((SELECT MAX(seq) + 1 FROM \"__ai_message\" WHERE session_id = $1), 0), $2, $3)",
    )
    .bind(session)
    .bind(match msg.role {
        Role::User => "user",
        Role::Assistant => "assistant",
    })
    .bind(serde_json::to_value(&msg.content).unwrap_or(Value::Null))
    .execute(pool)
    .await?;
    Ok(())
}

#[derive(Debug, Default, Clone, Copy)]
struct Totals {
    input_tokens: i64,
    output_tokens: i64,
    cost_usd: f64,
    tool_calls: i32,
}

async fn totals(pool: &PgPool, session: &str) -> sqlx::Result<Totals> {
    let row: (i64, i64, f64, i32) = sqlx::query_as(
        "SELECT input_tokens, output_tokens, cost_usd::float8, tool_calls FROM \"__ai_session\" WHERE id = $1",
    )
    .bind(session)
    .fetch_one(pool)
    .await?;
    Ok(Totals {
        input_tokens: row.0,
        output_tokens: row.1,
        cost_usd: row.2,
        tool_calls: row.3,
    })
}

async fn add_usage(
    pool: &PgPool,
    session: &str,
    input: u64,
    output: u64,
    cost: f64,
    tool_calls: i32,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE \"__ai_session\" SET input_tokens = input_tokens + $2, output_tokens = output_tokens + $3, \
         cost_usd = cost_usd + $4::numeric, tool_calls = tool_calls + $5, modified = NOW() WHERE id = $1",
    )
    .bind(session)
    .bind(input as i64)
    .bind(output as i64)
    .bind(format!("{:.6}", cost))
    .bind(tool_calls)
    .execute(pool)
    .await?;
    Ok(())
}

fn system_prompt(ctx: &RequestContext) -> String {
    format!(
        "{}\n\n# Context\n\nToday is {}. The signed-in user is {} with roles: {}.{}",
        SYSTEM_PROMPT,
        chrono::Utc::now().format("%Y-%m-%d (%A)"),
        ctx.user,
        ctx.roles.join(", "),
        if ctx.has_role("System Manager") {
            ""
        } else {
            " They are not a System Manager, so they cannot propose schema changes; you can explain and read only."
        }
    )
}

fn tool_defs(tools: Option<&dyn ai::ToolSource>) -> Vec<ToolDef> {
    ai::tool_specs_with(tools)
        .into_iter()
        .map(|s| ToolDef {
            name: s.name,
            description: s.description,
            input_schema: s.input_schema,
        })
        .collect()
}

/// Which tools the model gets.
pub enum Tools {
    /// The site's tools, and the plugins' (the assistant).
    Site {
        script_limits: loom_core::script::ScriptLimits,
        plugin_tools: Option<std::sync::Arc<dyn ai::ToolSource>>,
    },
    /// These and no others (Plugin Studio): the model never gets the
    /// site's tools.
    Only(std::sync::Arc<dyn ai::ToolSource>),
}

/// Process one user message in `session`: loop over model calls and tool
/// calls until the model ends its turn or a limit is hit. Events go to
/// `events`; everything is logged in `__ai_message`.
pub async fn run(
    assistant: &Assistant,
    ctx: &RequestContext,
    session: &str,
    text: String,
    script_limits: loom_core::script::ScriptLimits,
    plugin_tools: Option<std::sync::Arc<dyn ai::ToolSource>>,
    events: &UnboundedSender<AgentEvent>,
) -> Result<(), String> {
    let tools = Tools::Site {
        script_limits,
        plugin_tools,
    };
    run_with(
        assistant,
        ctx,
        session,
        text,
        system_prompt(ctx),
        tools,
        events,
    )
    .await
}

/// `run` with its own system prompt and tools.
pub async fn run_with(
    assistant: &Assistant,
    ctx: &RequestContext,
    session: &str,
    text: String,
    system: String,
    tools: Tools,
    events: &UnboundedSender<AgentEvent>,
) -> Result<(), String> {
    let provider = assistant.provider.clone().ok_or_else(|| {
        assistant
            .disabled_reason
            .clone()
            .unwrap_or_else(|| "the assistant is not configured".into())
    })?;
    let pool = ctx.pool().clone();
    let limits = assistant.limits;
    let db = |e: sqlx::Error| e.to_string();

    let mut history = messages(&pool, session).await.map_err(db)?;
    let user_msg = Message {
        role: Role::User,
        content: vec![Block::Text { text }],
    };
    append(&pool, session, &user_msg).await.map_err(db)?;
    history.push(user_msg);

    enum Dispatch<'a> {
        Site(ToolEnv<'a>),
        Only(std::sync::Arc<dyn ai::ToolSource>),
    }
    let (dispatch, tool_defs) = match tools {
        Tools::Site {
            script_limits,
            plugin_tools,
        } => {
            let defs = tool_defs(plugin_tools.as_deref());
            let env = ToolEnv {
                ctx,
                limits: script_limits,
                session: Some(session.to_string()),
                tools: plugin_tools,
            };
            (Dispatch::Site(env), defs)
        }
        Tools::Only(source) => {
            let defs = source
                .specs()
                .into_iter()
                .map(|s| ToolDef {
                    name: s.name,
                    description: s.description,
                    input_schema: s.input_schema,
                })
                .collect();
            (Dispatch::Only(source), defs)
        }
    };

    for _ in 0..limits.max_turns_per_message {
        let t = totals(&pool, session).await.map_err(db)?;
        if (t.input_tokens + t.output_tokens) as u64 >= limits.max_tokens {
            return Err(format!(
                "this conversation reached its token limit ({}); start a new one",
                limits.max_tokens
            ));
        }
        if t.cost_usd >= limits.max_cost_usd {
            return Err(format!(
                "this conversation reached its cost limit (${:.2}); start a new one",
                limits.max_cost_usd
            ));
        }

        let (text_tx, mut text_rx) = unbounded_channel::<String>();
        let forward = events.clone();
        let pump = tokio::spawn(async move {
            while let Some(delta) = text_rx.recv().await {
                let _ = forward.send(AgentEvent::Text { delta });
            }
        });
        let req = LlmRequest {
            system: system.clone(),
            messages: history.clone(),
            tools: tool_defs.clone(),
            max_tokens: limits.max_output_tokens,
        };
        let resp = provider.send(&req, &text_tx).await;
        drop(text_tx);
        let _ = pump.await;
        let resp = resp.map_err(|e| e.to_string())?;

        let cost = resp.usage.input_tokens as f64 * limits.input_cost_per_mtok / 1e6
            + resp.usage.output_tokens as f64 * limits.output_cost_per_mtok / 1e6;
        let calls: Vec<(String, String, Value)> = resp
            .content
            .iter()
            .filter_map(|b| match b {
                Block::ToolUse { id, name, input } => {
                    Some((id.clone(), name.clone(), input.clone()))
                }
                _ => None,
            })
            .collect();
        add_usage(
            &pool,
            session,
            resp.usage.input_tokens,
            resp.usage.output_tokens,
            cost,
            calls.len() as i32,
        )
        .await
        .map_err(db)?;
        let assistant_msg = Message {
            role: Role::Assistant,
            content: resp.content.clone(),
        };
        append(&pool, session, &assistant_msg).await.map_err(db)?;
        history.push(assistant_msg);

        if calls.is_empty() || resp.stop_reason != "tool_use" {
            break;
        }

        let t = totals(&pool, session).await.map_err(db)?;
        let over_limit = t.tool_calls > limits.max_tool_calls as i32;
        let mut results = Vec::new();
        for (id, name, input) in calls {
            let _ = events.send(AgentEvent::ToolCall {
                id: id.clone(),
                name: name.clone(),
                input: input.clone(),
            });
            let (ok, value) = if over_limit {
                (
                    false,
                    json!({ "error": { "code": "limit", "message": format!("tool call limit ({}) reached for this conversation; summarise and stop", limits.max_tool_calls) } }),
                )
            } else {
                let out = match &dispatch {
                    Dispatch::Site(env) => ai::call(env, &name, input).await,
                    Dispatch::Only(source) => {
                        source.call(ctx, &name, input).await.unwrap_or_else(|| {
                            Err(ai::ToolError::new(
                                "unknown_tool",
                                format!("there is no tool named '{name}'"),
                            ))
                        })
                    }
                };
                match out {
                    Ok(v) => (true, v),
                    Err(e) => (false, json!({ "error": e })),
                }
            };
            if let Some(cs) = value.get("changeset").and_then(Value::as_str) {
                let _ = events.send(AgentEvent::Changeset {
                    name: cs.to_string(),
                });
            }
            let _ = events.send(AgentEvent::ToolResult {
                id: id.clone(),
                name,
                ok,
                result: value.clone(),
            });
            let mut content = value.to_string();
            if content.len() > MAX_RESULT_CHARS {
                content.truncate(MAX_RESULT_CHARS);
                content.push_str("… (truncated)");
            }
            results.push(Block::ToolResult {
                tool_use_id: id,
                content,
                is_error: !ok,
            });
        }
        let tool_msg = Message {
            role: Role::User,
            content: results,
        };
        append(&pool, session, &tool_msg).await.map_err(db)?;
        history.push(tool_msg);
    }

    let t = totals(&pool, session).await.map_err(db)?;
    let _ = events.send(AgentEvent::Usage {
        input_tokens: t.input_tokens,
        output_tokens: t.output_tokens,
        cost_usd: t.cost_usd,
        tool_calls: t.tool_calls,
    });
    Ok(())
}
