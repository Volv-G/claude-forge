//! Local speech-to-text over REST (docs/design/page-speech-local.md), with a fake transcriber:
//! no model, no `whisper-cli`, no network.

use crate::common::*;
use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use forge_engine::speech::{wav, FakeTranscriber, SpeechService};
use forge_server::auth::Role;
use forge_server::ServerOptions;
use serde_json::{json, Value};
use std::sync::Arc;
use tower::ServiceExt;

struct Offline;

impl forge_engine::speech::download::Fetch for Offline {
    fn open(&self, _url: &str) -> Result<Box<dyn std::io::Read + Send>, String> {
        Err("no network in tests".into())
    }
}

fn clip() -> Vec<u8> {
    wav::encode(&vec![300i16; 16_000], 16_000, 1, 16)
}

struct Reply {
    status: StatusCode,
    retry_after: Option<String>,
    text: String,
}

impl Reply {
    fn json(&self) -> Value {
        serde_json::from_str(&self.text).unwrap_or(Value::Null)
    }
}

async fn post_audio(c: &Ctx, auth: &str, content_type: &str, query: &str, body: Vec<u8>) -> Reply {
    let req = Request::builder()
        .method("POST")
        .uri(format!("/api/speech/transcribe{query}"))
        .header(header::AUTHORIZATION, auth)
        .header(header::CONTENT_TYPE, content_type)
        .body(Body::from(body))
        .unwrap();
    let res = c.app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let retry_after = res
        .headers()
        .get(header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .map(String::from);
    let bytes = axum::body::to_bytes(res.into_body(), 1 << 20)
        .await
        .unwrap();
    Reply {
        status,
        retry_after,
        text: String::from_utf8_lossy(&bytes).into_owned(),
    }
}

fn ctx(tag: &str) -> (Ctx, Arc<FakeTranscriber>) {
    let c = setup(
        tag,
        &[
            ("boss", Role::Admin),
            ("op", Role::Operator),
            ("view", Role::Viewer),
        ],
        ServerOptions {
            require_auth: true,
            ..Default::default()
        },
    );
    let fake = FakeTranscriber::new("hello from the fake engine");
    c.engine.set_speech(SpeechService::new(
        c.data.join("speech"),
        fake.clone(),
        Arc::new(Offline),
    ));
    (c, fake)
}

async fn put_settings(c: &Ctx, auth: &str, body: Value) -> Resp {
    call(
        &c.app,
        "PUT",
        "/api/speech/settings",
        &[("authorization", auth)],
        Some(body),
    )
    .await
}

async fn enable(c: &Ctx) {
    let boss = basic("boss", "boss-password");
    let r = call(
        &c.app,
        "PUT",
        "/api/speech/settings",
        &[("authorization", boss.as_str())],
        Some(json!({"enabled": true})),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_disabled_engine_answers_503_not_set_up() {
    let (c, _) = ctx("speech-disabled");
    let op = basic("op", "op-password");
    let r = post_audio(&c, &op, "audio/wav", "", clip()).await;
    assert_eq!(r.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        (r.json()["code"].as_str(), r.json()["problem"].as_str()),
        (Some("not_set_up"), Some("disabled")),
        "{}",
        r.text
    );
    let s = call(
        &c.app,
        "GET",
        "/api/speech",
        &[("authorization", op.as_str())],
        None,
    )
    .await;
    assert_eq!(s.status, StatusCode::OK);
    assert_eq!(
        (
            s.body["local"]["enabled"].as_bool(),
            s.body["local"]["ready"].as_bool(),
            s.body["local"]["problem"].as_str()
        ),
        (Some(false), Some(false), Some("disabled"))
    );
    let _ = std::fs::remove_dir_all(&c.data);
}

#[tokio::test(flavor = "multi_thread")]
async fn operators_transcribe_viewers_and_anonymous_do_not() {
    let (c, fake) = ctx("speech-roles");
    enable(&c).await;
    let (op, view) = (basic("op", "op-password"), basic("view", "view-password"));
    let r = post_audio(&c, &op, "audio/wav", "?lang=en-US", clip()).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert_eq!(r.json()["text"], json!("hello from the fake engine"));
    assert_eq!(r.json()["duration_ms"], json!(1000));
    assert_eq!(fake.started(), 1);
    // `audio/x-wav; charset` style types work too.
    assert_eq!(
        post_audio(&c, &op, "Audio/X-WAV; foo=bar", "", clip())
            .await
            .status,
        StatusCode::OK
    );
    assert_eq!(
        post_audio(&c, &view, "audio/wav", "", clip()).await.status,
        StatusCode::FORBIDDEN
    );
    let anon = Request::builder()
        .method("POST")
        .uri("/api/speech/transcribe")
        .header(header::CONTENT_TYPE, "audio/wav")
        .body(Body::from(clip()))
        .unwrap();
    assert_eq!(
        c.app.clone().oneshot(anon).await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(fake.started(), 2, "refused requests never reach the engine");
    let _ = std::fs::remove_dir_all(&c.data);
}

#[tokio::test(flavor = "multi_thread")]
async fn bad_types_sizes_and_wavs_get_their_status_and_errors_never_echo_the_body() {
    let (c, fake) = ctx("speech-bad");
    enable(&c).await;
    let op = basic("op", "op-password");
    assert_eq!(
        post_audio(&c, &op, "application/json", "", clip())
            .await
            .status,
        StatusCode::UNSUPPORTED_MEDIA_TYPE
    );
    assert_eq!(
        post_audio(&c, &op, "audio/webm", "", clip()).await.status,
        StatusCode::UNSUPPORTED_MEDIA_TYPE
    );

    let marker = b"SECRET-AUDIO-MARKER-12345".to_vec();
    let r = post_audio(&c, &op, "audio/wav", "", marker).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert!(!r.text.contains("SECRET-AUDIO-MARKER"), "{}", r.text);

    let r = post_audio(
        &c,
        &op,
        "audio/wav",
        "",
        wav::encode(&vec![0; 1000], 16_000, 1, 16),
    )
    .await;
    assert_eq!(
        r.status,
        StatusCode::PAYLOAD_TOO_LARGE,
        "a clip under 0.3 s"
    );
    let r = post_audio(&c, &op, "audio/wav", "", vec![0u8; 5 * 1024 * 1024]).await;
    assert_eq!(
        r.status,
        StatusCode::PAYLOAD_TOO_LARGE,
        "over the body limit"
    );
    let r = post_audio(&c, &op, "audio/wav", "?lang=xx", clip()).await;
    assert_eq!(
        r.status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "unknown language: {}",
        r.text
    );
    let r = post_audio(
        &c,
        &op,
        "audio/wav",
        &format!("?lang={}", "a".repeat(60)),
        clip(),
    )
    .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(fake.started(), 0);
    let _ = std::fs::remove_dir_all(&c.data);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_engine_failure_is_a_502_without_details() {
    let (c, fake) = ctx("speech-fail");
    enable(&c).await;
    fake.fail_with(forge_engine::speech::SpeechError::Engine(
        "the speech engine failed: engine crashed (exit 3)".into(),
    ));
    let r = post_audio(&c, &basic("op", "op-password"), "audio/wav", "", clip()).await;
    assert_eq!(r.status, StatusCode::BAD_GATEWAY);
    assert!(r.json()["error"]
        .as_str()
        .unwrap()
        .contains("engine crashed"));
    let _ = std::fs::remove_dir_all(&c.data);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_per_minute_limit_answers_429_with_retry_after() {
    let (c, _) = ctx("speech-rate");
    enable(&c).await;
    let op = basic("op", "op-password");
    for _ in 0..forge_engine::speech::PER_MINUTE {
        assert_eq!(
            post_audio(&c, &op, "audio/wav", "", clip()).await.status,
            StatusCode::OK
        );
    }
    let r = post_audio(&c, &op, "audio/wav", "", clip()).await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS);
    assert!(r.retry_after.is_some());
    let _ = std::fs::remove_dir_all(&c.data);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_status_has_no_paths_and_settings_are_for_admins() {
    let (c, _) = ctx("speech-status");
    enable(&c).await;
    let (boss, op) = (basic("boss", "boss-password"), basic("op", "op-password"));
    let s = call(
        &c.app,
        "GET",
        "/api/speech",
        &[("authorization", op.as_str())],
        None,
    )
    .await;
    assert_eq!(s.status, StatusCode::OK);
    let text = s.body.to_string();
    assert!(
        !text.contains(c.data.to_string_lossy().as_ref()) && !text.contains("whisper-cli"),
        "{text}"
    );
    assert_eq!(s.body["local"]["ready"], json!(true));
    assert_eq!(s.body["local"]["limits"]["per_minute"], json!(20));

    assert_eq!(
        call(
            &c.app,
            "GET",
            "/api/speech/settings",
            &[("authorization", op.as_str())],
            None
        )
        .await
        .status,
        StatusCode::FORBIDDEN
    );
    let g = call(
        &c.app,
        "GET",
        "/api/speech/settings",
        &[("authorization", boss.as_str())],
        None,
    )
    .await;
    assert_eq!(g.status, StatusCode::OK);
    assert_eq!(
        (g.body["enabled"].as_bool(), g.body["model"].as_str()),
        (Some(true), Some("small-q5_1"))
    );

    assert_eq!(
        put_settings(&c, &boss, json!({"model": "tiny"}))
            .await
            .status,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        put_settings(&c, &boss, json!({"threads": 0})).await.status,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        put_settings(&c, &boss, json!({"nope": 1})).await.status,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let ok = put_settings(&c, &boss, json!({"model": "base-q5_1", "gpu": false})).await;
    assert_eq!(
        (ok.status, ok.body["model"].as_str()),
        (StatusCode::OK, Some("base-q5_1"))
    );
    let _ = std::fs::remove_dir_all(&c.data);
}

#[tokio::test(flavor = "multi_thread")]
async fn model_routes_are_admin_only_and_only_know_the_catalogue() {
    let (c, _) = ctx("speech-models");
    let (boss, op) = (basic("boss", "boss-password"), basic("op", "op-password"));
    assert_eq!(
        call(
            &c.app,
            "POST",
            "/api/speech/models/base-q5_1/download",
            &[("authorization", op.as_str())],
            Some(json!({}))
        )
        .await
        .status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        call(
            &c.app,
            "DELETE",
            "/api/speech/models/base-q5_1",
            &[("authorization", op.as_str())],
            None
        )
        .await
        .status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        call(
            &c.app,
            "POST",
            "/api/speech/models/https%3A%2F%2Fevil.example%2Fx/download",
            &[("authorization", boss.as_str())],
            Some(json!({}))
        )
        .await
        .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        call(
            &c.app,
            "DELETE",
            "/api/speech/models/base-q5_1",
            &[("authorization", boss.as_str())],
            None
        )
        .await
        .status,
        StatusCode::NOT_FOUND,
        "not installed"
    );
    let r = call(
        &c.app,
        "POST",
        "/api/speech/models/base-q5_1/download",
        &[("authorization", boss.as_str())],
        Some(json!({})),
    )
    .await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.body);
    let _ = std::fs::remove_dir_all(&c.data);
}
