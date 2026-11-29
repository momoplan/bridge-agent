    fn update_required_config(relay: &FakeRelay, dir: &std::path::Path) -> AgentConfig {
        let mut config = AgentConfig::example();
        config.platform.environment_key = Some("test".into());
        config.platform.workspace_id = Some(1);
        config.relay.url = relay.url.clone();
        config.relay.agent_id = "dev_update_required".to_string();
        config.relay.token = "saved-token".to_string();
        config.relay.reconnect_secs = 1;
        config.runtime.log_file_dir = Some(dir.join("logs").display().to_string());
        config.runtime.event_server_enabled = false;
        config.runtime.service_registration_enabled = false;
        config.services.clear();
        config
    }

    #[tokio::test]
    async fn capabilities_report_the_client_version_and_platform() {
        let mut relay = FakeRelay::start();
        let dir = tempdir().unwrap();
        let manager = AgentRuntimeManager::new();
        manager
            .start(update_required_config(&relay, dir.path()), &dir.path().join("agent-config.json"))
            .await
            .unwrap();
        let mut session = relay.accept().await;
        let DeviceFrameKind::Capabilities(capabilities) = session.next_frame().await else {
            panic!("capabilities must be the first device frame");
        };
        assert_eq!(capabilities.client_version.as_deref(), Some(env!("CARGO_PKG_VERSION")));
        assert_eq!(capabilities.client_platform.as_deref(), Some(std::env::consts::OS));
        assert_eq!(capabilities.client_arch.as_deref(), Some(std::env::consts::ARCH));
        assert_eq!(
            capabilities.client_os_version,
            crate::current_os_version().unwrap(),
            "the update check and Relay see the same OS version"
        );
        manager.stop().await.unwrap();
    }

    fn update_notice() -> v1::RelayFrame {
        v1::RelayFrame {
            frame: Some(RelayFrameKind::UpdateRequired(v1::UpdateRequired {
                minimum_supported_version: "9.0.0".into(),
                message: "请升级".into(),
                platform: std::env::consts::OS.into(),
            })),
        }
    }

    #[tokio::test]
    async fn update_required_before_start_reconnects_with_admission_still_restricted() {
        let mut relay = FakeRelay::start();
        let dir = tempdir().unwrap();
        let manager = AgentRuntimeManager::new();
        manager.require_update("需要官方更新".into()).await;
        manager.start(update_required_config(&relay, dir.path()), &dir.path().join("config.json")).await.unwrap();
        let mut session = relay.accept().await;
        assert!(matches!(session.next_frame().await, DeviceFrameKind::Capabilities(_)));
        session.close();
        let mut session = relay.accept().await;
        assert!(matches!(session.next_frame().await, DeviceFrameKind::Capabilities(_)));
        session.send_frame(v1::RelayFrame { frame: Some(RelayFrameKind::RegisteredAck(v1::RegisteredAck {
            agent_id: "dev_update_required".into(), workspace_id: 1, connection_id: "second".into(),
            registered_at_epoch_seconds: 1, heartbeat_timeout_secs: 75,
        })) }).await;
        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            loop {
                let snapshot = manager.snapshot().await;
                if snapshot.relay_registered {
                    assert_eq!(snapshot.status, RuntimeStatus::UpdateRequired);
                    assert_eq!(snapshot.last_error.as_deref(), Some("需要官方更新"));
                    break;
                }
                tokio::task::yield_now().await;
            }
        }).await.unwrap();
        manager.stop().await.unwrap();
    }

    #[tokio::test]
    async fn update_required_connect_rejection_waits_for_shutdown() {
        let relay = FakeRelay::rejecting(tonic::Code::FailedPrecondition);
        let dir = tempdir().unwrap();
        let manager = AgentRuntimeManager::new();
        manager.require_update("需要官方更新".into()).await;
        manager.start(update_required_config(&relay, dir.path()), &dir.path().join("config.json")).await.unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            while manager.snapshot().await.status != RuntimeStatus::UpdateRequired {
                tokio::task::yield_now().await;
            }
        }).await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(1200)).await;
        assert_eq!(relay.attempts(), 1);
        assert!(!manager.snapshot().await.relay_registered);
        manager.stop().await.unwrap();
    }
