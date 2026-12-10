//! The question tools (`ask_human`, `cancel_question`, `end_turn`): definitions and implementations shared by every surface.

use super::*;

/// Who is asking.
pub(crate) enum Asking<'a> {
    Prime(&'a str),
    Exec(&'a str, &'a str),
    Overseer,
}

pub(crate) fn cancel_question_def() -> Value {
    tool(
        "cancel_question",
        "Withdraw one of your own open questions (e.g. it became moot): it disappears from the user's dialog. Only questions you asked can be withdrawn.",
        json!({"qid": {"type": "string", "description": "the question id, e.g. Q3"}}),
        &["qid"],
    )
}

/// Withdraw an open question the caller asked itself.
pub(crate) fn cancel_question(s: &AppState, who: Asking<'_>, qid: &str) -> ToolOut {
    let (scope, exec) = match who {
        Asking::Prime(p) => (p.to_string(), None),
        Asking::Overseer => (forge_engine::questions::OVERSEER_SCOPE.to_string(), None),
        Asking::Exec(r, e) => (s.engine.run_question_scope(r).map_err(|e| e.to_string())?, Some(e.to_string())),
    };
    let q = s.engine.questions().get(&scope, qid).ok_or_else(|| format!("question `{qid}` not found"))?;
    let mine = match &exec {
        Some(e) => q.asker.exec_id.as_deref() == Some(e.as_str()),
        None => q.asker.is_prime(),
    };
    if !mine {
        return Err(format!("question `{qid}` was not asked by you"));
    }
    s.engine.questions().cancel(&scope, qid).map_err(|e| e.to_string())?;
    Ok(Value::String(format!("Question {qid} withdrawn.")))
}

pub(crate) fn end_turn_def() -> Value {
    tool(
        "end_turn",
        forge_engine::turn::END_TURN_DESCRIPTION,
        json!({
            "status": {"type": "string", "enum": ["done", "waiting_for_run", "waiting_for_human", "blocked"]},
            "summary": {"type": "string", "description": "one or two sentences: what you did / what you wait for"},
            "question_id": {"type": "string", "description": "waiting_for_human: id of your open question (optional if you have exactly one)"},
            "run_ids": {"type": "array", "items": {"type": "string"}, "description": "waiting_for_run: the runs you wait for"},
            "reason": {"type": "string", "description": "blocked: why you can't continue"}
        }),
        &["status", "summary"],
    )
}

pub(crate) fn end_turn_ack(t: forge_engine::turn::TurnStatus) -> Value {
    json!(format!("Turn recorded as {}. End your turn now.", serde_json::to_value(t.status).ok().and_then(|v| v.as_str().map(String::from)).unwrap_or_default()))
}

pub(crate) fn end_turn_prime(s: &AppState, project: &str, a: &Value) -> ToolOut {
    s.chat.end_turn(project, a).map(end_turn_ack)
}

pub(crate) fn ask_human_def() -> Value {
    tool(
        "ask_human",
        "Ask the human user a question and get their answer. Use it only when the decision is genuinely theirs (a preference, an approval, missing information only they have); don't ask what you can decide or find out yourself. Prefer `options` over open questions. The user sees a dialog and answers with a choice, several choices, free text (which can include images, attached to the answer as [image-1], …, and files, attached as [file-1], … with their local path), optionally with details for the chosen options, or dismisses the question with an explanation (you then get the explanation).",
        json!({
            "question": {"type": "string", "description": "the question (markdown)"},
            "options": {"type": "array", "items": {"type": "string"}, "description": "choices to offer"},
            "multiple": {"type": "boolean", "description": "let the user pick several options (default false: exactly one)"},
            "allow_free_text": {"type": "boolean", "description": "also offer an `Other…` free-text answer (default true)"},
            "context": {"type": "string", "description": "why you are asking / what depends on it (markdown)"},
            "allow_details": {"type": "boolean", "description": "with options: let the user add free-text details (and images/files) to the chosen option(s); the answer then arrives as `choice: …` and `details: …` lines (default true; false: no details box)"},
            "direct": {"type": "boolean", "description": "true: the question goes straight to the user and is never answered or filtered by the overseer. Use it for approvals and for manual steps with outcome options like Done (default false: the overseer may answer it first)"},
            "wait": {"type": "boolean", "description": "true: this call blocks until the user answers and returns the answer. false: returns at once and the answer arrives later as a message `[human answer to Q<n>] …`. Default: false for Prime, true for pipeline agents"},
        }),
        &["question"],
    )
}

pub(crate) fn new_question(a: &Value, default_wait: bool) -> Result<forge_engine::questions::NewQuestion, String> {
    let options = match a.get("options") {
        None | Some(Value::Null) => vec![],
        Some(v) => v
            .as_array()
            .ok_or("`options` must be an array of strings")?
            .iter()
            .map(|x| x.as_str().map(String::from).ok_or_else(|| format!("`options` must all be strings, got {x}")))
            .collect::<Result<Vec<_>, _>>()?,
    };
    let flag = |k: &str, default: bool| -> Result<bool, String> {
        match a.get(k) {
            None | Some(Value::Null) => Ok(default),
            Some(Value::Bool(b)) => Ok(*b),
            Some(_) => Err(format!("`{k}` must be true or false")),
        }
    };
    Ok(forge_engine::questions::NewQuestion {
        question: req_str(a, "question")?.to_string(),
        options,
        multiple: flag("multiple", false)?,
        allow_free_text: flag("allow_free_text", true)?,
        allow_details: flag("allow_details", true)?,
        context: opt_str(a, "context").map(String::from),
        wait: flag("wait", default_wait)?,
        direct: flag("direct", false)?,
    })
}

pub(crate) async fn ask_human(s: &AppState, who: Asking<'_>, a: &Value) -> ToolOut {
    let n = new_question(a, matches!(who, Asking::Exec(..)))?;
    let asked = match who {
        Asking::Overseer => s.engine.ask_human_overseer(&n),
        Asking::Prime(p) => s.engine.ask_human_prime(p, &n),
        Asking::Exec(r, e) => s.engine.ask_human_exec(r, e, &n),
    };
    let (q, pending) = asked.map_err(|e| e.to_string())?;
    match pending {
        // Dropping this future (the call was abandoned) cancels the question.
        Some(p) => answer_result(s, &p.wait().await),
        None => Ok(Value::String(format!(
            "Question {id} posted to the user. The answer will arrive as a message `[human answer to {id}] …` (or `[human dismissed {id}] …`); carry on meanwhile.",
            id = q.id
        ))),
    }
}

/// The result of a blocking `ask_human`: the answer as text, plus its images as image content
/// blocks (each introduced by its label, `[image-1]`), like the images of a chat message.
pub(crate) fn answer_result(s: &AppState, q: &forge_engine::questions::Question) -> ToolOut {
    let mut text = forge_engine::questions::tool_result(q)?;
    // Files: paths and excerpts, framed as untrusted data.
    text.push_str(&s.engine.questions().answer_files_text(q));
    let (images, missing) = s.engine.questions().answer_images(q);
    if !missing.is_empty() {
        text.push_str(&format!("\n({} could not be attached: the files are missing)", missing.iter().map(|l| format!("[{l}]")).collect::<Vec<_>>().join(", ")));
    }
    if images.is_empty() {
        return Ok(Value::String(text));
    }
    let mut blocks = vec![json!({"type": "text", "text": text})];
    for img in images {
        blocks.push(json!({"type": "text", "text": format!("[{}]", img.label)}));
        blocks.push(json!({"type": "image", "data": img.data, "mimeType": img.media_type}));
    }
    Ok(super::rpc::content_result(blocks))
}

/// `ask_human`, `cancel_question` and `end_turn`: on every surface.
pub(crate) struct QuestionTools;

impl ToolSet for QuestionTools {
    fn defs(&self) -> Vec<Value> {
        vec![ask_human_def(), cancel_question_def(), end_turn_def()]
    }
}
