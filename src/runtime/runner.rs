struct RuntimeRunner {
    event_queue: Option<EventQueue>,
    inner: Arc<RuntimeInner>,
    log_limit: usize,
    config: AgentConfig,
    config_path: String,
    relay_endpoint: Url,
    registry: Arc<RwLock<ServiceRegistry>>,
}

impl RuntimeRunner {
    async fn run(
        &self,
        mut shutdown_rx: watch::Receiver<bool>,
        apply_rx: &mut mpsc::UnboundedReceiver<RuntimeRegistryUpdate>,
        event_rx: &mut mpsc::Receiver<LocalAppEventSubmission>,
        audit_rx: &mut mpsc::UnboundedReceiver<RuntimeAuditLog>,
    ) -> Result<()> {
        if self.event_queue.is_none() {
            return self.run_local_control(shutdown_rx, apply_rx, audit_rx).await;
        }
        loop {
            if *shutdown_rx.borrow() {
                break;
            }

            self.update_snapshot(
                RuntimeStatus::Connecting,
                None,
                self.config.relay.agent_id.clone(),
                self.config.relay.url.clone(),
                self.config_path.clone(),
            )
            .await;
            self.push_log("info", &format!("connecting to {}", self.relay_endpoint))
                .await;

            if !self
                .connect_once(&mut shutdown_rx, apply_rx, event_rx, audit_rx)
                .await
            {
                break;
            }
            if self
                .wait_for_reconnect(&mut shutdown_rx, apply_rx, audit_rx)
                .await
            {
                break;
            }
        }

        self.update_snapshot(
            RuntimeStatus::Stopped,
            None,
            self.config.relay.agent_id.clone(),
            self.config.relay.url.clone(),
            self.config_path.clone(),
        )
        .await;
        self.push_log("info", "runtime stopped").await;
        Ok(())
    }

    async fn run_local_control(
        &self,
        mut shutdown_rx: watch::Receiver<bool>,
        apply_rx: &mut mpsc::UnboundedReceiver<RuntimeRegistryUpdate>,
        audit_rx: &mut mpsc::UnboundedReceiver<RuntimeAuditLog>,
    ) -> Result<()> {
        self.update_snapshot(
            RuntimeStatus::AuthorizationRequired,
            Some("设备身份不完整，请完成浏览器授权；本地控制服务仍可用".into()),
            self.config.relay.agent_id.clone(), self.config.relay.url.clone(), self.config_path.clone(),
        ).await;
        while !*shutdown_rx.borrow() {
            tokio::select! {
                _ = shutdown_rx.changed() => break,
                Some(update) = apply_rx.recv() => { self.apply_registry_update(update).await; },
                Some(audit) = audit_rx.recv() => self.push_audit_log(audit).await,
            }
        }
        Ok(())
    }

    async fn connect_once(
        &self,
        shutdown_rx: &mut watch::Receiver<bool>,
        apply_rx: &mut mpsc::UnboundedReceiver<RuntimeRegistryUpdate>,
        event_rx: &mut mpsc::Receiver<LocalAppEventSubmission>,
        audit_rx: &mut mpsc::UnboundedReceiver<RuntimeAuditLog>,
    ) -> bool {
        if let Some(queue) = &self.event_queue {
            queue.subscriptions(None).await.ok();
        }
        let capabilities = self.current_capabilities().await;
        match timeout(
            Duration::from_secs(RELAY_CONNECT_TIMEOUT_SECS),
            open_relay_channel(
                &self.relay_endpoint,
                &self.config.relay.agent_id,
                &self.config.relay.token,
                capabilities,
            ),
        )
        .await
        {
            Ok(Ok(channel)) => {
                self.push_log("info", "connected to relay, waiting for registration")
                    .await;
                let Err(err) = self
                    .handle_connection(channel, shutdown_rx, apply_rx, event_rx, audit_rx)
                    .await
                else {
                    return true;
                };
                if self.wait_after_update_rejection(&err, shutdown_rx).await {
                    return false;
                }
                self.enter_backoff(err.to_string(), &format!("connection ended: {err:#}"))
                    .await;
                true
            }
            Ok(Err(err))
                if err
                    .downcast_ref::<tonic::Status>()
                    .is_some_and(is_relay_authorization_error) =>
            {
                self.update_snapshot(
                    RuntimeStatus::AuthorizationRequired,
                    Some(RELAY_AUTHORIZATION_REQUIRED_MESSAGE.to_string()),
                    self.config.relay.agent_id.clone(),
                    self.config.relay.url.clone(),
                    self.config_path.clone(),
                )
                .await;
                self.push_log(
                    "warn",
                    &format!("relay rejected the saved device credential; reconnect paused until reauthorization: {err}"),
                )
                .await;
                wait_until_shutdown(shutdown_rx).await;
                false
            }
            Ok(Err(err)) => {
                if self.wait_after_update_rejection(&err, shutdown_rx).await {
                    return false;
                }
                self.enter_backoff(err.to_string(), &format!("connect failed: {err:#}"))
                    .await;
                true
            }
            Err(_) => {
                let message = format!("relay connect timed out after {RELAY_CONNECT_TIMEOUT_SECS}s");
                self.enter_backoff(message.clone(), &message).await;
                true
            }
        }
    }

    async fn enter_backoff(&self, error: String, log_message: &str) {
        if let Some(queue) = &self.event_queue {
            if let Err(error) = queue.subscriptions(None).await {
                tracing::error!(%error, "cannot invalidate device subscriptions");
            }
        }
        self.update_snapshot(
            RuntimeStatus::Backoff,
            Some(error),
            self.config.relay.agent_id.clone(),
            self.config.relay.url.clone(),
            self.config_path.clone(),
        )
        .await;
        self.push_log("warn", log_message).await;
    }

    async fn wait_for_reconnect(
        &self,
        shutdown_rx: &mut watch::Receiver<bool>,
        apply_rx: &mut mpsc::UnboundedReceiver<RuntimeRegistryUpdate>,
        audit_rx: &mut mpsc::UnboundedReceiver<RuntimeAuditLog>,
    ) -> bool {
        tokio::select! {
            _ = shutdown_rx.changed() => true,
            Some(update) = apply_rx.recv() => {
                self.apply_registry_update(update).await;
                false
            }
            Some(audit) = audit_rx.recv() => {
                self.push_audit_log(audit).await;
                false
            }
            _ = sleep(Duration::from_secs(self.config.relay.reconnect_secs)) => false,
        }
    }

    async fn handle_connection(
        &self,
        channel: RelayChannel,
        shutdown_rx: &mut watch::Receiver<bool>,
        apply_rx: &mut mpsc::UnboundedReceiver<RuntimeRegistryUpdate>,
        event_rx: &mut mpsc::Receiver<LocalAppEventSubmission>,
        audit_rx: &mut mpsc::UnboundedReceiver<RuntimeAuditLog>,
    ) -> Result<()> {
        let keepalive_interval = Duration::from_secs(RELAY_KEEPALIVE_INTERVAL_SECS);
        RelayConnection {
            runner: self,
            outbound: channel.outbound,
            inbound: channel.inbound,
            keepalive: interval_at(
                tokio::time::Instant::now() + keepalive_interval,
                keepalive_interval,
            ),
            last_relay_seen: tokio::time::Instant::now(),
            registered_workspace: None,
            pending_events: PendingEventWaiters::new(),
            invocations: FuturesUnordered::new(),
            streams: StreamPumps::new(),
        }
        .run(shutdown_rx, apply_rx, event_rx, audit_rx)
        .await
    }

    async fn current_capabilities(&self) -> AgentMessage {
        let registry = self.registry.read().await;
        AgentMessage::Capabilities(AgentCapabilities {
            agent_id: self.config.relay.agent_id.clone(),
            protocol_version: AGENT_PROTOCOL_VERSION.to_string(),
            protocol_features: vec![
                crate::file_transfer::PROTOCOL_FEATURE.to_string(),
                AGENT_PROTOCOL_FEATURE_REGISTERED_ACK.to_string(),
                relay::contracts::device_events::BOUND_LOCAL_APP_INVOKE_FEATURE.to_owned(),
                relay::contracts::device_events::BOUND_EVENT_ORIGIN_FEATURE.to_owned(),
                AGENT_PROTOCOL_FEATURE_LOCAL_APP_EVENTS_V2.to_string(),
                crate::protocol::AGENT_PROTOCOL_FEATURE_SUBSCRIPTION_CHANGES.to_string(),
                AGENT_PROTOCOL_FEATURE_LOCAL_APP_CAPABILITIES_V3.to_string(),
                AGENT_PROTOCOL_FEATURE_LOCAL_APP_STREAMS.to_string(),
            ],
            services: registry.definitions(),
            local_apps: registry.local_app_definitions(),
        })
    }

    async fn apply_registry_update(&self, update: RuntimeRegistryUpdate) -> AgentMessage {
        {
            let mut registry = self.registry.write().await;
            *registry = update.registry;
        }
        AgentMessage::Capabilities(AgentCapabilities {
            agent_id: self.config.relay.agent_id.clone(),
            protocol_version: AGENT_PROTOCOL_VERSION.to_string(),
            protocol_features: vec![
                crate::file_transfer::PROTOCOL_FEATURE.to_string(),
                AGENT_PROTOCOL_FEATURE_REGISTERED_ACK.to_string(),
                relay::contracts::device_events::BOUND_LOCAL_APP_INVOKE_FEATURE.to_owned(),
                relay::contracts::device_events::BOUND_EVENT_ORIGIN_FEATURE.to_owned(),
                AGENT_PROTOCOL_FEATURE_LOCAL_APP_EVENTS_V2.to_string(),
                crate::protocol::AGENT_PROTOCOL_FEATURE_SUBSCRIPTION_CHANGES.to_string(),
                AGENT_PROTOCOL_FEATURE_LOCAL_APP_CAPABILITIES_V3.to_string(),
                AGENT_PROTOCOL_FEATURE_LOCAL_APP_STREAMS.to_string(),
            ],
            services: update.services,
            local_apps: update.local_apps,
        })
    }

    async fn update_snapshot(
        &self,
        status: RuntimeStatus,
        last_error: Option<String>,
        agent_id: String,
        relay_url: String,
        config_path: String,
    ) {
        let snapshot = {
            let mut state = self.inner.state.lock().await;
            let revision = state.snapshot.revision.saturating_add(1);
            state.snapshot = RuntimeSnapshot {
                revision,
                status,
                config_path: Some(config_path),
                agent_id: Some(agent_id),
                relay_url: Some(relay_url),
                relay_registered: false,
                relay_registered_at: None,
                last_relay_seen_at: None,
                log_file_path: state.snapshot.log_file_path.clone(),
                last_error,
                last_event_at: now_ms(),
            };
            state.last_relay_seen_event_at = None;
            state.snapshot.clone()
        };
        publish_runtime_event(&self.inner, RuntimeEvent::SnapshotChanged(snapshot));
    }
}

impl RelayConnection<'_> {
    async fn send_registry_update(&mut self, update: RuntimeRegistryUpdate) -> Result<()> {
        let capabilities = self.runner.apply_registry_update(update).await;
        self.send(capabilities).await?;
        self.runner
            .push_log("info", "runtime capabilities updated and sent to relay")
            .await;
        Ok(())
    }

    async fn send_local_event(&mut self, submission: LocalAppEventSubmission) -> Result<()> {
        if submission.response.is_closed() {
            return Ok(());
        }
        if let Some(reason) = self.runner.inner.required_update.get() {
            let _ = submission.response.send(Err(reason.clone()));
            return Ok(());
        }
        let event = submission.event;
        let event_id = event.event_id.clone();
        let app_id = event.app_id.clone();
        let event_name = event.event.clone();
        let event_key = (app_id.clone(), event_id.clone());
        if !register_event_waiter(&mut self.pending_events, event_key, submission.response) {
            return Ok(());
        }
        self.send(AgentMessage::LocalAppEventEmitted(event)).await?;
        self.runner
            .push_log_with_metadata(
                "info",
                &format!("local app event {app_id}.{event_name} sent to relay"),
                LogMetadata::category("local_app_event")
                    .event(event_name)
                    .event_id(event_id)
                    .outcome("sent"),
            )
            .await;
        Ok(())
    }

    async fn send_keepalive(&mut self) -> Result<()> {
        prune_closed_event_waiters(&mut self.pending_events);
        if self.runner.inner.cloud_calls.exhausted(&self.outbound) {
            bail!("reconnecting after all cloud call receipts timed out");
        }
        if self.last_relay_seen.elapsed() > Duration::from_secs(RELAY_HEARTBEAT_TIMEOUT_SECS) {
            bail!(
                "relay heartbeat timed out after {}s without server frame",
                RELAY_HEARTBEAT_TIMEOUT_SECS
            );
        }
        self.send_frame(heartbeat_frame()).await
    }

    async fn send(&mut self, message: AgentMessage) -> Result<()> {
        self.send_frame(encode_device_frame(message)?).await
    }

    async fn send_frame(&mut self, frame: DeviceFrame) -> Result<()> {
        self.outbound
            .send(frame)
            .await
            .map_err(|_| anyhow::anyhow!("relay device stream closed"))
    }

    async fn handle_frame(&mut self, frame: RelayFrame) -> Result<()> {
        self.mark_relay_seen().await;
        match decode_relay_frame(frame).context("invalid relay frame")? {
            RelayInbound::Message(message) => self.handle_agent_message(message).await?,
            RelayInbound::CloudReply(reply) => {
                if self.runner.inner.cloud_calls.receive(&self.outbound, reply).is_err() {
                    self.runner
                        .push_log("warn", "ignored cloud method receipt lacking correlation information")
                        .await;
                }
            }
            RelayInbound::Heartbeat => {}
            RelayInbound::Unsupported => {
                self.runner
                    .push_log("warn", "ignored unsupported relay frame")
                    .await;
            }
            RelayInbound::UpdateRequired(notice) => restrict_runtime(&self.runner.inner, notice.status_detail()).await,
        }
        Ok(())
    }

    async fn mark_relay_seen(&mut self) {
        self.last_relay_seen = tokio::time::Instant::now();
        self.runner.update_relay_seen().await;
    }

    async fn handle_agent_message(&mut self, message: AgentMessage) -> Result<()> {
        match message {
            AgentMessage::RegisteredAck(ack) => self.handle_registered_ack(ack).await,
            AgentMessage::EventAck(ack) => self.handle_event_ack(ack).await,
            AgentMessage::DeviceSubscriptions(snapshot) => self.runner.event_queue.as_ref()
                .context("device authorization required for event subscriptions")?
                .subscriptions(Some(snapshot)).await?,
            AgentMessage::InvokeRequest(request) => {
                self.queue_invocation(AgentMessage::InvokeRequest(request)).await?
            }
            AgentMessage::BoundLocalAppInvokeRequest(request) => {
                self.queue_invocation(AgentMessage::BoundLocalAppInvokeRequest(request)).await?
            }
            AgentMessage::LocalAppInvokeRequest(request) => {
                self.queue_invocation(AgentMessage::LocalAppInvokeRequest(request)).await?
            }
            AgentMessage::StreamAttach(attach) => {
                if let Some(reason) = self.runner.inner.required_update.get() {
                    return self.send(stream_closed(&attach.attach_id, StreamCloseCode::AppUnavailable, reason.clone())).await;
                }
                let target = self.runner.registry.read().await.local_app_stream(&attach.app_id);
                if let Some(closed) = self.streams.attach(attach, target) {
                    self.send(closed).await?;
                }
            }
            AgentMessage::StreamDetach(detach) => self.streams.detach(&detach.attach_id),
            AgentMessage::Error(err) => {
                self.runner
                    .push_log("warn", &format!("relay error: {}", err.message))
                    .await;
            }
            AgentMessage::StreamOutput(_)
            | AgentMessage::StreamResync(_)
            | AgentMessage::StreamClosed(_)
            | AgentMessage::Capabilities(_)
            | AgentMessage::InvokeResult(_)
            | AgentMessage::LocalAppInvokeResult(_)
            | AgentMessage::LocalAppEventEmitted(_) => {}
        }
        Ok(())
    }

    async fn handle_registered_ack(&mut self, ack: crate::protocol::RegisteredAck) {
        self.registered_workspace = (ack.agent_id == self.runner.config.relay.agent_id && ack.workspace_id > 0
            && self.runner.config.platform.workspace_id == Some(ack.workspace_id)).then_some(ack.workspace_id);
        if self.registered_workspace.is_some() {
            self.runner.inner.cloud_calls.connect(self.outbound.clone());
        } else {
            self.runner.inner.cloud_calls.disconnect(&self.outbound);
        }
        self.runner.update_registered_snapshot(&ack).await;
        self.runner
            .push_log(
                "info",
                &format!(
                    "registered on relay as {} connection {}",
                    ack.agent_id, ack.connection_id
                ),
            )
            .await;
    }

    async fn handle_event_ack(&mut self, ack: EventAck) {
        let Some(waiters) = self
            .pending_events
            .remove(&(ack.app_id.clone(), ack.event_id.clone()))
        else {
            return;
        };
        for waiter in waiters {
            let _ = waiter.send(Ok(ack.clone()));
        }

    }


}

async fn wait_until_shutdown(shutdown_rx: &mut watch::Receiver<bool>) {
    while !*shutdown_rx.borrow() && shutdown_rx.changed().await.is_ok() {}
}

struct RelayConnection<'a> {
    runner: &'a RuntimeRunner,
    outbound: mpsc::Sender<DeviceFrame>,
    inbound: tonic::Streaming<RelayFrame>,
    keepalive: tokio::time::Interval,
    last_relay_seen: tokio::time::Instant,
    registered_workspace: Option<u64>,
    pending_events: PendingEventWaiters,
    // Owned by this connection: dropping it cancels pending futures, never replays them.
    invocations: FuturesUnordered<BoxFuture<'a, AgentMessage>>,
    // Owned by this connection: dropping it aborts every local app stream pump.
    streams: StreamPumps,
}

impl Drop for RelayConnection<'_> {
    fn drop(&mut self) {
        self.runner.inner.cloud_calls.disconnect(&self.outbound);
    }
}

impl RelayConnection<'_> {
    async fn run(
        mut self,
        shutdown_rx: &mut watch::Receiver<bool>,
        apply_rx: &mut mpsc::UnboundedReceiver<RuntimeRegistryUpdate>,
        event_rx: &mut mpsc::Receiver<LocalAppEventSubmission>,
        audit_rx: &mut mpsc::UnboundedReceiver<RuntimeAuditLog>,
    ) -> Result<()> {
        loop {
            tokio::select! {
                // Returning drops the sender, which ends the request stream.
                _ = shutdown_rx.changed() => break,
                Some(update) = apply_rx.recv() => {
                    self.send_registry_update(update).await?;
                }
                Some(submission) = event_rx.recv() => {
                    self.send_local_event(submission).await?;
                }
                Some(audit) = audit_rx.recv() => {
                    self.runner.push_audit_log(audit).await;
                }
                _ = self.keepalive.tick() => {
                    self.send_keepalive().await?;
                }
                Some(result) = self.invocations.next(), if !self.invocations.is_empty() => {
                    self.send(result).await?;
                }
                Some(frame) = self.streams.frames.recv() => {
                    self.streams.forwarded(&frame);
                    self.send(frame).await?;
                }
                frame = self.inbound.next() => {
                    let frame = frame
                        .context("relay closed the device stream")?
                        .context("relay device stream failed")?;
                    self.handle_frame(frame).await?;
                }
            }
        }
        Ok(())
    }
}

impl RuntimeRunner {
    async fn update_registered_snapshot(&self, ack: &crate::protocol::RegisteredAck) {
        let snapshot = {
            let mut state = self.inner.state.lock().await;
            let now = now_ms();
            state.snapshot.revision = state.snapshot.revision.saturating_add(1);
            let restriction = self.inner.required_update.get();
            state.snapshot.status = if restriction.is_some() { RuntimeStatus::UpdateRequired } else { RuntimeStatus::Online };
            state.snapshot.relay_registered = true;
            state.snapshot.relay_registered_at = Some(ack.registered_at_epoch_seconds);
            state.snapshot.last_relay_seen_at = Some(now);
            state.snapshot.last_error = restriction.cloned();
            state.snapshot.last_event_at = now;
            state.last_relay_seen_event_at = Some(now);
            state.snapshot.clone()
        };
        publish_runtime_event(&self.inner, RuntimeEvent::SnapshotChanged(snapshot));
    }

    async fn update_relay_seen(&self) {
        let snapshot = {
            let mut state = self.inner.state.lock().await;
            let now = now_ms();
            state.snapshot.revision = state.snapshot.revision.saturating_add(1);
            state.snapshot.last_relay_seen_at = Some(now);
            let should_emit = state
                .last_relay_seen_event_at
                .is_none_or(|last| now.saturating_sub(last) >= RELAY_SEEN_EVENT_INTERVAL_MS);
            if should_emit {
                state.last_relay_seen_event_at = Some(now);
                Some(state.snapshot.clone())
            } else {
                None
            }
        };
        if let Some(snapshot) = snapshot {
            publish_runtime_event(&self.inner, RuntimeEvent::SnapshotChanged(snapshot));
        }
    }

    async fn push_log(&self, level: &str, message: &str) {
        push_log_entry(
            &self.inner,
            self.log_limit,
            level,
            message,
            LogMetadata::default(),
        )
        .await;
    }

    async fn push_log_with_metadata(&self, level: &str, message: &str, metadata: LogMetadata) {
        push_log_entry(&self.inner, self.log_limit, level, message, metadata).await;
    }

    async fn push_audit_log(&self, audit: RuntimeAuditLog) {
        push_log_entry(
            &self.inner,
            self.log_limit,
            &audit.level,
            &audit.message,
            audit.metadata,
        )
        .await;
    }
}
