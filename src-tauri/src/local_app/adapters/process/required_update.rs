impl ConnectorProcessManager {
    /// Serialize with admitted starts. Running connectors may still owe replies.
    pub(crate) async fn restrict_for_required_update(&self, reason: String) {
        *self.start_admission.write().await = Some(reason);
    }

    /// The verified package is ready. All admitted starts have finished and no new
    /// connector may start until the upgraded process takes ownership.
    pub(crate) async fn stop_restricted_connectors_for_install(&self, config: &Path) -> Result<(), String> {
        if self.start_admission.read().await.is_none() {
            return Ok(());
        }
        let failures = self.stop_all(config).await;
        if failures.is_empty() {
            Ok(())
        } else {
            Err(format!("安装更新前停止本地应用失败：{}", failures.join("；")))
        }
    }

}

#[cfg(test)]
mod required_update_tests {
    use super::*;

    #[tokio::test]
    async fn required_update_blocks_later_connector_starts_before_installation_lookup() {
        let manager = ConnectorProcessManager::default();
        let dir = tempfile::tempdir().unwrap();
        manager.restrict_for_required_update("需要更新".into()).await;
        let error = manager.start("uninstalled-app", dir.path(), Default::default()).await.unwrap_err();
        assert!(error.contains("必须先升级"), "{error}");
    }

    #[tokio::test]
    async fn required_update_shutdown_waits_for_an_admitted_start_to_finish() {
        let manager = ConnectorProcessManager::default();
        let in_flight_start = manager.start_admission.read().await;
        let (entered_tx, entered_rx) = oneshot::channel();
        let stopping = manager.clone();
        let stop = tokio::spawn(async move {
            entered_tx.send(()).unwrap();
            stopping.restrict_for_required_update("需要更新".into()).await
        });
        entered_rx.await.unwrap();
        assert!(!stop.is_finished(), "shutdown must wait until process creation finishes");
        drop(in_flight_start);
        stop.await.unwrap();
        assert!(manager.start("uninstalled-app", Path::new("unused"), Default::default()).await.unwrap_err().contains("必须先升级"));
    }
}
