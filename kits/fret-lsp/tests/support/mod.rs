use std::{path::Path, time::Duration};

use serde_json::{Value, json};
use tower_lsp_server::ls_types::Uri;

mod session;
pub mod workspace;

pub use session::{Session, at, position, uri};

impl Session {
    pub async fn with_capabilities(root: &Path, capabilities: Value) -> Self {
        Self::with_options(root, capabilities, Value::Null).await
    }

    pub async fn with_options(root: &Path, capabilities: Value, options: Value) -> Self {
        Self::with_catalog(root, capabilities, options, None).await
    }

    pub fn with_message_timeout(mut self, timeout: Duration) -> Self {
        self.message_timeout = timeout;
        self
    }

    pub async fn accept_registration(&mut self) -> Value {
        let request = self.read().await;
        assert_eq!(request["method"], "client/registerCapability");
        self.send(json!({"jsonrpc": "2.0", "id": request["id"], "result": null}))
            .await;
        request["params"]["registrations"].clone()
    }

    pub async fn change(&mut self, uri: &Uri, version: i32, changes: Value) {
        self.notify(
            "textDocument/didChange",
            json!({
                "textDocument": {"uri": uri, "version": version}, "contentChanges": changes
            }),
        )
        .await;
    }

    pub async fn request_at(
        &mut self,
        method: &str,
        uri: &Uri,
        source: &str,
        byte: usize,
    ) -> Value {
        self.request(method, at(uri, source, byte)).await
    }

    pub async fn replace_text(&mut self, uri: &Uri, version: i32, text: impl AsRef<str>) {
        self.change(uri, version, json!([{"text": text.as_ref()}]))
            .await;
    }

    pub async fn close(&mut self, uri: &Uri) {
        self.notify(
            "textDocument/didClose",
            json!({"textDocument": {"uri": uri}}),
        )
        .await;
    }

    pub async fn expect_clean_diagnostics(&mut self, uri: &Uri, version: i32) {
        let diagnostics = self.diagnostics(uri, Some(version)).await;
        assert!(
            diagnostics.is_empty(),
            "{} (version {version}): {diagnostics:?}",
            uri.as_str()
        );
    }
}
