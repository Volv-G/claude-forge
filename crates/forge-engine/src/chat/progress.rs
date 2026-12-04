use super::*;

/// `review #2 succeeded — approved: false, comments: "…"` (the number is the activation).
pub(super) fn progress_line(e: &Execution) -> String {
    let path = match e.id.split_once('#') {
        Some((node, n)) if n != "1" => format!("{node} #{n}"),
        Some((node, _)) => node.to_string(),
        None => e.id.clone(),
    };
    let status = if e.status == ExecStatus::Succeeded { "succeeded" } else { "failed" };
    let mut line = format!("{path} {status}");
    let detail = match (&e.status, &e.kind) {
        (ExecStatus::Failed, _) => e.error.as_deref().map(|err| first_line(err, 200)),
        (_, ExecKind::Agent) => {
            let fields: Vec<String> = e
                .outputs
                .as_object()
                .into_iter()
                .flatten()
                .filter(|(k, _)| !matches!(k.as_str(), "result" | "session_id" | "cost_usd" | "enabled"))
                .map(|(k, v)| match v {
                    Value::String(s) => format!("{k}: \"{}\"", first_line(s, 100)),
                    other => format!("{k}: {}", truncate(&other.to_string(), 100)),
                })
                .collect();
            (!fields.is_empty()).then(|| truncate(&fields.join(", "), 240))
        }
        (_, ExecKind::Task | ExecKind::If) => e.task.as_ref().and_then(|t| t.exit_code).map(|c| format!("exit {c}")),
        _ => None,
    };
    if let Some(d) = detail {
        line.push_str(&format!(" — {d}"));
    }
    line
}

/// How the chat transcript names the asker of a question (`run/exec (worker w)`).
pub(super) fn log_asker(asker: &crate::questions::Asker) -> String {
    match (&asker.run_id, &asker.exec_id) {
        _ if asker.is_prime() => "prime".to_string(),
        (Some(r), Some(e)) => match &asker.worker {
            Some(w) => format!("{r}/{e} (worker {w})"),
            None => format!("{r}/{e}"),
        },
        _ => "agent".to_string(),
    }
}

/// Cost of all runs that belong to a project.
pub(super) fn runs_cost(runs: &[RunSummary], project: &str) -> f64 {
    runs.iter().filter(|r| r.project_id.as_deref() == Some(project)).map(|r| r.cost_usd).sum()
}
