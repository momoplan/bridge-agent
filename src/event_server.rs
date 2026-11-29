use crate::config::{
    load_config, resolve_config_base_dir, save_config, AgentConfig, ServiceConfig,
    ServiceRegistration,
};
use crate::connector::{
    authorize_connector_asset_upload, authorized_event_source, connector_declares_asset_upload,
};
use crate::event_delivery::EventQueue;
use crate::logging::LogMetadata;
use crate::process_identity::is_bridge_agent_process_name;
use crate::protocol::LocalAppEventEmitted;
use crate::runtime::{RuntimeAuditLog, RuntimeRegistryUpdate};
use crate::services::ServiceRegistry;
#[cfg(windows)]
use crate::windows_process::{inspect_windows_process, terminate_windows_process};
#[cfg(windows)]
use crate::windows_tcp::find_windows_tcp_listener_pid;
#[cfg(test)]
use crate::windows_tcp::windows_listener_matches;
use anyhow::{Context, Result};
use axum::extract::{Path, Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use relay::contracts::{channel::AppPayload, device_events::LocalEventAccepted};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::ErrorKind;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::net::TcpListener;
use tokio::sync::{mpsc, watch, RwLock};
use tokio::time::sleep;

const PORT_RECLAIM_BIND_RETRIES: usize = 20;
const PORT_RECLAIM_RETRY_DELAY: Duration = Duration::from_millis(150);
const MAX_CONNECTOR_ASSET_BYTES: u64 = 5 * 1024 * 1024;

pub(crate) struct LocalEventServer {
    bind: SocketAddr,
    listener: TcpListener,
    state: EventServerState,
}

#[derive(Clone)]
struct EventServerState {
    required_update: Arc<std::sync::OnceLock<String>>,
    cloud_calls: crate::cloud_calls::CloudCalls,
    registry: Arc<RwLock<ServiceRegistry>>,
    event_queue: Option<EventQueue>,
    apply_tx: mpsc::UnboundedSender<RuntimeRegistryUpdate>,
    audit_tx: mpsc::UnboundedSender<RuntimeAuditLog>,
    config_path: PathBuf,
    event_enabled: bool,
    service_registration_enabled: bool,
    service_registration_token: Option<String>,
    asset_base_url: Option<String>,
    upload_timeout_secs: u64,
    relay_token: String,
    agent_id: String,
    workspace_id: Option<u64>,
    http_client: reqwest::Client,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UploadLocalAppAssetRequest {
    app_id: String,
    local_path: String,
    purpose: String,
    content_type: String,
    #[serde(default)]
    file_name: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct UploadLocalAppAssetResponse {
    result_type: &'static str,
    asset_id: String,
    object_key: Option<String>,
    download_url: Option<String>,
    expires_at: Option<String>,
    mime_type: String,
    size_bytes: u64,
    sha256: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct PrepareAssetUploadRequest {
    contract_version: asset_protocol::ContractVersion,
    agent_id: String,
    workspace_id: Option<u64>,
    purpose: String,
    app_id: String,
    content_type: String,
    file_name: String,
    size_bytes: u64,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PrepareAssetUploadResponse {
    contract_version: asset_protocol::ContractVersion,
    file_id: String,
    upload_url: String,
    method: String,
    headers: std::collections::BTreeMap<String, String>,
    object_key: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct EmitLocalAppEventRequest {
    app_id: String,
    event: String,
    #[serde(default)]
    payload: Value,
    #[serde(default)]
    event_id: Option<String>,
    #[serde(default)]
    occurred_at: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum RegisterServiceRequest {
    Public(ServiceRegistration),
    Raw {
        service: ServiceConfig,
        #[serde(default)]
        replace: bool,
    },
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ServiceManagementResponse {
    service: ServiceConfig,
    replaced: bool,
    runtime_applied: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct DeleteServiceResponse {
    service: String,
    deleted: bool,
    runtime_applied: bool,
}

struct EventApiError {
    status: StatusCode,
    message: String,
}

impl EventApiError {
    fn new(status: StatusCode, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }
}

impl IntoResponse for EventApiError {
    fn into_response(self) -> Response {
        (
            self.status,
            Json(json!({
                "error": self.message
            })),
        )
            .into_response()
    }
}

impl LocalEventServer {
    pub(crate) fn restrict_new_requests_with(
        &mut self,
        restriction: Arc<std::sync::OnceLock<String>>,
    ) {
        self.state.required_update = restriction;
    }

    pub(crate) async fn bind(
        config: &AgentConfig,
        config_path: PathBuf,
        registry: Arc<RwLock<ServiceRegistry>>,
        event_queue: Option<EventQueue>,
        apply_tx: mpsc::UnboundedSender<RuntimeRegistryUpdate>,
        audit_tx: mpsc::UnboundedSender<RuntimeAuditLog>,
        cloud_calls: crate::cloud_calls::CloudCalls,
    ) -> Result<Option<Self>> {
        let bind: SocketAddr = config
            .runtime
            .event_server_bind
            .parse()
            .with_context(|| "runtime.event_server_bind must be a socket address")?;
        let event_listener_enabled = config.runtime.event_server_enabled
            || config.runtime.service_registration_enabled
            || config
                .local_apps
                .iter()
                .filter(|app| app.enabled)
                .any(|app| connector_declares_asset_upload(&app.app_id).unwrap_or(false));
        let listener = if event_listener_enabled {
            bind_event_listener(bind).await
        } else if bind.ip().is_loopback() {
            // A first connector may be installed after the host starts. The module-only
            // endpoint must never reclaim a port held by another running host.
            TcpListener::bind(bind).await.map_err(anyhow::Error::from)
        } else {
            return Ok(None);
        }
        .with_context(|| format!("failed to bind local event server on {bind}"))?;
        let bind = listener.local_addr()?;
        Ok(Some(Self {
            bind,
            listener,
            state: EventServerState {
                required_update: Default::default(),
                cloud_calls,
                registry,
                event_queue,
                apply_tx,
                audit_tx,
                config_path,
                event_enabled: config.runtime.event_server_enabled,
                service_registration_enabled: config.runtime.service_registration_enabled,
                service_registration_token: config
                    .runtime
                    .service_registration_token
                    .as_deref()
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .map(ToOwned::to_owned),
                asset_base_url: asset_protocol::base_url(&config.relay.url),
                upload_timeout_secs: config.upload.timeout_secs,
                relay_token: config.relay.token.clone(),
                agent_id: config.relay.agent_id.clone(),
                workspace_id: config.platform.workspace_id,
                http_client: reqwest::Client::builder()
                    .connect_timeout(Duration::from_secs(15))
                    .redirect(reqwest::redirect::Policy::none())
                    .build()?,
            },
        }))
    }

    pub(crate) fn bind_addr(&self) -> SocketAddr {
        self.bind
    }

    pub(crate) async fn serve(self, mut shutdown_rx: watch::Receiver<bool>) -> Result<()> {
        let state = self.state;
        let app = Router::new()
            .route("/healthz", get(|| async { "ok" }))
            .route("/v1/local-app-events", post(emit_local_app_event))
            .route("/v1/local-app-assets", post(upload_local_app_asset))
            .route("/v1/services", get(list_services).post(register_service))
            .route(
                "/v1/services/{service}",
                put(replace_service).delete(delete_service),
            );
        let app = if self.bind.ip().is_loopback() {
            app.route(
                crate::cloud_calls::LOCAL_PATH,
                post(invoke_local_app_module),
            )
        } else {
            app
        };
        let app = app
            .with_state(state.clone())
            .layer(middleware::from_fn_with_state(state, audit_http_request));

        axum::serve(self.listener, app)
            .with_graceful_shutdown(async move {
                while !*shutdown_rx.borrow() {
                    if shutdown_rx.changed().await.is_err() {
                        break;
                    }
                }
            })
            .await
            .context("local event server stopped unexpectedly")
    }
}

include!("event_server/port_management.rs");
include!("event_server/event_emission.rs");
include!("event_server/asset_upload.rs");
async fn invoke_local_app_module(
    State(state): State<EventServerState>,
    headers: HeaderMap,
    Json(request): Json<crate::cloud_calls::Request>,
) -> Result<Json<crate::cloud_calls::Receipt>, EventApiError> {
    let credential = bearer_token(&headers)
        .filter(|_| {
            headers
                .get_all(axum::http::header::AUTHORIZATION)
                .iter()
                .count()
                == 1
        })
        .ok_or_else(|| {
            EventApiError::new(StatusCode::UNAUTHORIZED, "connector credential required")
        })?;
    let source = tokio::task::spawn_blocking(move || {
        crate::connector::authorized_module_caller(&state.config_path, &credential)
    })
    .await
    .map_err(|_| {
        EventApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "installation lookup failed",
        )
    })?
    .map_err(|_| {
        EventApiError::new(
            StatusCode::FORBIDDEN,
            "connector credential or installation is invalid",
        )
    })?;
    state
        .cloud_calls
        .call(source, request)
        .await
        .map(Json)
        .map_err(|error| {
            use crate::cloud_calls::DispatchError;
            let status = match error.downcast_ref::<DispatchError>() {
                Some(DispatchError::InvalidRequest) => StatusCode::BAD_REQUEST,
                Some(DispatchError::InFlight) => StatusCode::CONFLICT,
                Some(DispatchError::Timeout) => StatusCode::GATEWAY_TIMEOUT,
                None => StatusCode::SERVICE_UNAVAILABLE,
            };
            EventApiError::new(status, error.to_string())
        })
}

mod asset_protocol;
include!("event_server/service_management.rs");
include!("event_server/auth_and_audit.rs");

#[cfg(test)]
mod tests {
    use super::{
        content_type_matches_bytes, local_endpoint_covers_bind, parse_lsof_listening_owner,
        windows_listener_matches, LocalEventServer,
    };
    use crate::config::{save_config, AgentConfig};
    use crate::services::ServiceRegistry;
    use serde_json::json;
    use std::net::SocketAddr;
    use std::sync::Arc;
    use tempfile::tempdir;
    use tokio::sync::{mpsc, watch, RwLock};

    include!("event_server/tests/content_and_ports.rs");
    include!("event_server/tests/service_management.rs");
}
