/// Where an install, upgrade or sync of a local app stopped. The CLI and the
/// UI only receive the error text; the host logs record the stage as well.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ConnectorInstallStage {
    Resolve,
    Verify,
    Dependencies,
    Inspect,
    BeginLifecycle,
    Install,
    Capabilities,
    Start,
    Finalize,
    CompleteLifecycle,
}

impl ConnectorInstallStage {
    fn as_str(self) -> &'static str {
        match self {
            Self::Resolve => "resolve",
            Self::Verify => "verify",
            Self::Dependencies => "dependencies",
            Self::Inspect => "inspect",
            Self::BeginLifecycle => "begin_lifecycle",
            Self::Install => "install",
            Self::Capabilities => "capabilities",
            Self::Start => "start",
            Self::Finalize => "finalize",
            Self::CompleteLifecycle => "complete_lifecycle",
        }
    }
}

#[derive(Debug)]
struct ConnectorInstallFailure {
    stage: ConnectorInstallStage,
    error: String,
    /// The previous version was still healthy after the failure and the
    /// lifecycle was restored to it.
    restored_previous: bool,
}

trait AtConnectorInstallStage<T> {
    fn at_stage(self, stage: ConnectorInstallStage) -> Result<T, ConnectorInstallFailure>;
}

impl<T, E: std::fmt::Display> AtConnectorInstallStage<T> for Result<T, E> {
    fn at_stage(self, stage: ConnectorInstallStage) -> Result<T, ConnectorInstallFailure> {
        self.map_err(|error| ConnectorInstallFailure {
            stage,
            error: error.to_string(),
            restored_previous: false,
        })
    }
}

/// Request identity recorded with a failure. Only the requested app ID,
/// version and operation are copied; install sources and credentials are not.
struct ConnectorInstallLogRequest {
    operation: LocalAppInstallTaskOperation,
    app_id: String,
    version: String,
}

impl ConnectorInstallLogRequest {
    fn from_options(options: &ConnectorInstallOptions) -> Self {
        Self {
            operation: options.operation,
            app_id: options.identity.app_id.clone(),
            version: options.identity.version.to_string(),
        }
    }

    fn failure_message(&self, failure: &ConnectorInstallFailure) -> String {
        format!(
            "local app {operation} failed: appId={app_id} version={version} stage={stage}{restored}: {error}",
            operation = self.operation.log_name(),
            app_id = self.app_id,
            version = self.version,
            stage = failure.stage.as_str(),
            restored = if failure.restored_previous {
                " restoredPrevious=true"
            } else {
                ""
            },
            error = failure.error,
        )
    }
}

async fn log_connector_install_failure(
    runtime_manager: &AgentRuntimeManager,
    request: &ConnectorInstallLogRequest,
    failure: &ConnectorInstallFailure,
) {
    runtime_manager
        .push_desktop_log(
            "error",
            &request.failure_message(failure),
            LogMetadata::category("local_app_install")
                .event(request.operation.log_name())
                .outcome(if failure.restored_previous {
                    "restored_previous"
                } else {
                    "failed"
                }),
        )
        .await;
}

#[cfg(test)]
mod connector_install_failure_tests {
    use super::*;

    fn request(operation: LocalAppInstallTaskOperation) -> ConnectorInstallLogRequest {
        ConnectorInstallLogRequest {
            operation,
            app_id: "local/demo".into(),
            version: "1.2.3".into(),
        }
    }

    #[test]
    fn failure_message_names_operation_app_version_stage_and_error() {
        let failure = Err::<(), _>("新版应用已安装，但启动失败: 退出码 Some(1)")
            .at_stage(ConnectorInstallStage::Start)
            .unwrap_err();
        assert_eq!(
            request(LocalAppInstallTaskOperation::Install).failure_message(&failure),
            "local app install failed: appId=local/demo version=1.2.3 stage=start: 新版应用已安装，但启动失败: 退出码 Some(1)"
        );
    }

    #[test]
    fn failure_message_marks_restored_previous_version() {
        let failure = ConnectorInstallFailure {
            stage: ConnectorInstallStage::Install,
            error: "应用升级失败".into(),
            restored_previous: true,
        };
        assert_eq!(
            request(LocalAppInstallTaskOperation::Sync).failure_message(&failure),
            "local app sync failed: appId=local/demo version=1.2.3 stage=install restoredPrevious=true: 应用升级失败"
        );
    }

    #[tokio::test]
    async fn failure_is_recorded_in_runtime_logs() {
        let runtime = AgentRuntimeManager::new();
        let failure = Err::<(), _>("所选来源应用及版本必须与安装请求一致")
            .at_stage(ConnectorInstallStage::Resolve)
            .unwrap_err();
        log_connector_install_failure(
            &runtime,
            &request(LocalAppInstallTaskOperation::Upgrade),
            &failure,
        )
        .await;
        let logs = runtime.logs(10).await;
        let entry = logs.last().expect("failure log entry");
        assert_eq!(entry.level, "error");
        assert_eq!(
            entry.metadata.category.as_deref(),
            Some("local_app_install")
        );
        assert_eq!(entry.metadata.event.as_deref(), Some("upgrade"));
        assert_eq!(entry.metadata.outcome.as_deref(), Some("failed"));
        assert!(entry.message.contains("stage=resolve"));
    }
}
