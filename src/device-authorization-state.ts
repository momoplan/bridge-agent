import type { CredentialStatus, RuntimeStatus } from "./app/types";

export type DeviceAuthorizationState =
  | "unauthorized"
  | "identity_incomplete"
  | "authorizing"
  | "request_expired"
  | "reauthorization_required"
  | "authorized";

export const authorizationLabels = {
  unauthorized: "未授权",
  identity_incomplete: "授权信息不完整",
  authorizing: "授权中",
  request_expired: "授权请求已过期",
  reauthorization_required: "需重新授权"
} satisfies Record<Exclude<DeviceAuthorizationState, "authorized">, string>;

export const authorizationActions = {
  unauthorized: "去授权",
  identity_incomplete: "去授权",
  authorizing: "授权中",
  request_expired: "重新发起授权",
  reauthorization_required: "重新授权"
} satisfies Record<Exclude<DeviceAuthorizationState, "authorized">, string>;

export interface DeviceAuthorizationInputs {
  workspaceId: string;
  credentials: CredentialStatus;
  runtimeStatus?: RuntimeStatus;
  authorizationPending?: boolean;
  requestExpired?: boolean;
}

export function deriveDeviceAuthorizationState({
  workspaceId,
  credentials,
  runtimeStatus,
  authorizationPending,
  requestExpired
}: DeviceAuthorizationInputs): DeviceAuthorizationState {
  if (authorizationPending) return "authorizing";

  // Only a complete identity can reach Relay. A local-only runtime also
  // reports authorization_required, without ever attempting a connection.
  const identity = credentials.device_identity;
  const complete = identity === "configured" &&
    Boolean(workspaceId.trim()) && credentials.relay_token_configured;
  if (complete && runtimeStatus !== "authorization_required") return "authorized";
  if (requestExpired) return "request_expired";
  if (complete) return "reauthorization_required";
  return identity === "unconfigured" ? "unauthorized" : "identity_incomplete";
}

export function deviceAuthorizationLocksCapabilities(
  state: DeviceAuthorizationState
): boolean {
  return state !== "authorized";
}
