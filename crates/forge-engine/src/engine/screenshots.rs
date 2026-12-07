//! The engine's side of screenshots (docs/screenshots.md): the registered capturer, the shot
//! store and the log entry that shows a shot where the agent works.

use super::Engine;
use crate::model::LogBody;
use crate::screenshot::store::{ShotMeta, ShotScope, ShotStore};
use crate::screenshot::{BrowserCapturer, CaptureConfig, CaptureError, CaptureRequest, CaptureResult, Capturer};
use std::sync::Arc;

impl Engine {
    /// Take a capture through the registered capturer.
    pub async fn capture(&self, req: CaptureRequest) -> Result<CaptureResult, CaptureError> {
        let capturer = self.inner.capturer.read().unwrap().clone();
        capturer.capture(req).await
    }

    /// Replace the capturer (server tests register a fake one).
    pub fn set_capturer(&self, capturer: Arc<dyn Capturer>) {
        *self.inner.capturer.write().unwrap() = capturer;
    }

    /// Use a headless browser with these settings (`forge serve --browser`).
    pub fn set_capture_config(&self, config: CaptureConfig) {
        self.set_capturer(Arc::new(BrowserCapturer::new(config)));
    }

    /// The settings of the registered capturer.
    pub fn capture_config(&self) -> CaptureConfig {
        self.inner.capturer.read().unwrap().config()
    }

    pub fn shots(&self) -> &ShotStore {
        &self.inner.shots
    }

    /// Show a stored shot in the log of the execution that took it.
    pub fn log_screenshot(&self, run_id: &str, exec_id: &str, shot: &ShotMeta) {
        let scope = ShotScope::Run(run_id.to_string());
        let body = LogBody::Screenshot { shot: shot.clone(), url: scope.image_url(&shot.id) };
        if let Ok(handle) = self.inner.registry.handle(run_id) {
            handle.log(exec_id, body);
        }
    }
}

impl Engine {
    /// Forge's own loopback base (`http://127.0.0.1:<port>`), once the server listens.
    pub fn mcp_base(&self) -> Option<String> {
        self.inner.sessions.mcp_base()
    }
}
