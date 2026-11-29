/// Release version reported to Relay in `Capabilities`.
const CLIENT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Platform reported to Relay, the same value the release update check sends.
fn client_platform() -> &'static str {
    std::env::consts::OS
}

/// Architecture reported to Relay, the same value the release update check sends.
fn client_arch() -> &'static str {
    std::env::consts::ARCH
}

/// OS version reported to Relay. Read once; an unreadable version is reported
/// as unknown, as the release service then selects without OS compatibility.
fn client_os_version() -> Option<String> {
    static OS_VERSION: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    OS_VERSION
        .get_or_init(|| match crate::current_os_version() {
            Ok(version) => version,
            Err(error) => {
                tracing::warn!(%error, "cannot read the OS version for relay capabilities");
                None
            }
        })
        .clone()
}

/// The minimum version required for business calls on this connection.
#[derive(Debug, Clone, PartialEq, Eq)]
struct RelayUpdateRequired {
    minimum_supported_version: String,
    message: String,
}

impl RelayUpdateRequired {
    fn status_detail(&self) -> String {
        format!(
            "{}（最低支持版本 {}，当前版本 {CLIENT_VERSION}）",
            self.message, self.minimum_supported_version
        )
    }
}

async fn restrict_runtime(inner: &RuntimeInner, reason: String) {
    let detail = inner.required_update.get_or_init(|| reason);
    let snapshot = {
        let mut state = inner.state.lock().await;
        if matches!(state.snapshot.status, RuntimeStatus::Stopped | RuntimeStatus::Stopping | RuntimeStatus::UpdateRequired) {
            return;
        }
        state.snapshot.status = RuntimeStatus::UpdateRequired;
        state.snapshot.last_error = Some(detail.clone());
        state.snapshot.revision = state.snapshot.revision.saturating_add(1);
        state.snapshot.last_event_at = now_ms();
        state.snapshot.clone()
    };
    tracing::warn!(%detail, "client update required; new business calls restricted");
    publish_runtime_event(inner, RuntimeEvent::SnapshotChanged(snapshot));
}

impl RuntimeRunner {
    /// An explicit terminal status from the peer ends admission for this process.
    async fn wait_after_update_rejection(
        &self, error: &anyhow::Error, shutdown: &mut watch::Receiver<bool>,
    ) -> bool {
        let Some(reason) = self.inner.required_update.get() else { return false };
        if !error.downcast_ref::<tonic::Status>().is_some_and(|status| status.code() == tonic::Code::FailedPrecondition) {
            return false;
        }
        self.update_snapshot(
            RuntimeStatus::UpdateRequired, Some(reason.clone()), self.config.relay.agent_id.clone(),
            self.config.relay.url.clone(), self.config_path.clone(),
        ).await;
        wait_until_shutdown(shutdown).await;
        true
    }
}
