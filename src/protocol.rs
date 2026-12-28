use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const AGENT_PROTOCOL_VERSION: &str = "4.0.0";
pub const AGENT_PROTOCOL_FEATURE_REGISTERED_ACK: &str = "registered_ack";
pub const AGENT_PROTOCOL_FEATURE_SUBSCRIPTION_CHANGES: &str = "device_subscription_changes_v1";
pub const AGENT_PROTOCOL_FEATURE_LOCAL_APP_EVENTS_V2: &str = "local_app_events_v2";
pub const AGENT_PROTOCOL_FEATURE_LOCAL_APP_CAPABILITIES_V3: &str = "local_app_capabilities_v3";
pub use relay::contracts::device_streams::LOCAL_APP_STREAMS_FEATURE as AGENT_PROTOCOL_FEATURE_LOCAL_APP_STREAMS;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AgentMessage {
    Capabilities(AgentCapabilities),
    RegisteredAck(RegisteredAck),
    InvokeRequest(InvokeRequest),
    InvokeResult(InvokeResult),
    LocalAppInvokeRequest(LocalAppInvokeRequest),
    #[serde(skip)]
    BoundLocalAppInvokeRequest(Box<BoundLocalAppInvokeRequest>),
    LocalAppInvokeResult(InvokeResult),
    LocalAppEventEmitted(LocalAppEventEmitted),
    EventAck(EventAck),
    DeviceSubscriptions(DeviceSubscriptions),
    StreamAttach(StreamAttach),
    StreamDetach(StreamDetach),
    StreamOutput(StreamOutput),
    StreamResync(StreamResync),
    StreamClosed(StreamClosed),
    Error(ProtocolError),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentCapabilities {
    pub agent_id: String,
    pub protocol_version: String,
    #[serde(default)]
    pub protocol_features: Vec<String>,
    #[serde(default)]
    pub services: Vec<ServiceDefinition>,
    #[serde(default)]
    pub local_apps: Vec<LocalAppDefinition>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegisteredAck {
    pub agent_id: String,
    pub workspace_id: u64,
    pub connection_id: String,
    pub registered_at_epoch_seconds: u64,
    pub heartbeat_timeout_secs: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServiceDefinition {
    pub name: String,
    pub description: String,
    pub methods: Vec<MethodDefinition>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MethodDefinition {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
    #[serde(default, rename = "responseMode", alias = "response_mode")]
    pub response_mode: ResponseMode,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ResponseMode {
    #[default]
    Cmodel,
    Plain,
    Passthrough,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EventDefinition {
    pub name: String,
    pub description: String,
    #[serde(default)]
    pub payload_schema: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LocalAppDefinition {
    #[serde(skip)]
    pub installed_source: Option<relay::contracts::device_events::InstalledLocalAppSource>,
    pub app_id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub methods: Vec<MethodDefinition>,
    #[serde(default)]
    pub events: Vec<EventDefinition>,
}

/// Decoded only from the authenticated Relay device channel.
#[derive(Debug, Clone)]
pub struct BoundLocalAppInvokeRequest {
    pub request_id: String,
    pub workspace_id: u64,
    pub source: relay::contracts::device_events::InstalledLocalAppSource,
    pub method: String,
    pub arguments: Value,
}

pub use relay::contracts::device_events::{DeviceSubscriptions, EventAck, LocalAppEventEmitted};
pub use relay::contracts::device_streams::{
    StreamAttach, StreamCloseCode, StreamClosed, StreamDetach, StreamOutput, StreamResync,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InvokeRequest {
    pub request_id: String,
    pub service: String,
    pub method: String,
    #[serde(default)]
    pub arguments: Value,
    #[serde(default)]
    pub timeout_secs: Option<u64>,
    /// Content Relay resolved for a `files.download` FileReference. Decoded only from
    /// the authenticated Relay device channel, never from the arguments.
    #[serde(skip)]
    pub resolved_file: Option<ResolvedFile>,
}

/// Holds a short-lived signed URL, so `Debug` prints only the file name.
#[derive(Clone)]
pub struct ResolvedFile {
    pub file_name: String,
    pub mime_type: String,
    pub size_bytes: u64,
    pub url: String,
    pub headers: std::collections::BTreeMap<String, String>,
}

impl std::fmt::Debug for ResolvedFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ResolvedFile")
            .field("file_name", &self.file_name)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LocalAppInvokeRequest {
    pub request_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<u64>,
    pub app_id: String,
    pub method: String,
    #[serde(default)]
    pub arguments: Value,
    #[serde(default)]
    pub timeout_secs: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InvokeResult {
    pub request_id: String,
    pub success: bool,
    #[serde(default)]
    pub data: Option<Value>,
    #[serde(default)]
    pub error: Option<InvokeError>,
    pub duration_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InvokeError {
    /// Validated CModel public details only; internal diagnostics stay in message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub public_details: Option<Value>,
    pub code: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProtocolError {
    pub request_id: Option<String>,
    pub message: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn method_response_mode_defaults_to_cmodel_and_serializes_as_camel_case() {
        let defaulted: MethodDefinition = serde_json::from_value(json!({
            "name": "invoke",
            "description": "",
            "input_schema": {}
        }))
        .unwrap();
        assert_eq!(defaulted.response_mode, ResponseMode::Cmodel);

        let serialized = serde_json::to_value(MethodDefinition {
            name: "invoke".to_string(),
            description: String::new(),
            input_schema: json!({}),
            response_mode: ResponseMode::Passthrough,
        })
        .unwrap();
        assert_eq!(serialized["responseMode"], "passthrough");
        assert!(serialized.get("response_mode").is_none());
    }

    #[test]
    fn local_app_definition_requires_canonical_camel_case_identity() {
        assert!(serde_json::from_value::<LocalAppDefinition>(json!({
            "app_id": "com.baijimu.connector.test",
            "name": "Test",
            "version": "1.0.0",
            "description": "",
            "methods": [],
            "events": []
        }))
        .is_err());
        let definition: LocalAppDefinition = serde_json::from_value(json!({
            "appId": "com.baijimu.connector.test",
            "name": "Test",
            "version": "1.0.0",
            "description": "",
            "methods": [],
            "events": []
        }))
        .unwrap();

        let serialized = serde_json::to_value(definition).unwrap();
        assert_eq!(serialized["appId"], "com.baijimu.connector.test");
        assert!(serialized.get("app_id").is_none());
    }
}
