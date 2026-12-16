import { describe, expect, it } from "vitest";
import {
  deriveDeviceAuthorizationState,
  deviceAuthorizationLocksCapabilities
} from "./device-authorization-state";

const fresh = {
  workspaceId: "",
  credentials: { device_identity: "unconfigured", relay_token_configured: false },
  runtimeStatus: "authorization_required"
} as const;
const registered = {
  workspaceId: "433",
  credentials: { device_identity: "configured", relay_token_configured: true }
} as const;

describe("device authorization state", () => {
  it.each(["authorization_required", "stopped", undefined] as const)(
    "keeps first launch unauthorized with runtime %s",
    (runtimeStatus) => {
      expect(deriveDeviceAuthorizationState({ ...fresh, runtimeStatus })).toBe("unauthorized");
    }
  );

  it("requires a complete native identity even with both workspace and token", () => {
    expect(deriveDeviceAuthorizationState({
      ...registered, runtimeStatus: "authorization_required",
      credentials: { device_identity: "incomplete", relay_token_configured: true }
    })).toBe("identity_incomplete");
  });

  it("separates relay rejection from a connection failure", () => {
    expect(deriveDeviceAuthorizationState({
      ...registered, runtimeStatus: "authorization_required"
    })).toBe("reauthorization_required");
    expect(deriveDeviceAuthorizationState({
      ...registered, runtimeStatus: "backoff"
    })).toBe("authorized");
  });

  it("keeps request expiry separate from invalidation of saved credentials", () => {
    expect(deriveDeviceAuthorizationState({ ...fresh, authorizationPending: true })).toBe("authorizing");
    expect(deriveDeviceAuthorizationState({ ...fresh, requestExpired: true })).toBe("request_expired");
    expect(deriveDeviceAuthorizationState({ ...registered, requestExpired: true })).toBe("authorized");
  });

  it.each(["unauthorized", "identity_incomplete", "authorizing", "request_expired", "reauthorization_required"] as const)(
    "locks platform capabilities while %s",
    (state) => expect(deviceAuthorizationLocksCapabilities(state)).toBe(true)
  );

  it("unlocks capabilities only after authoritative credentials exist", () => {
    expect(deviceAuthorizationLocksCapabilities("authorized")).toBe(false);
  });
});
