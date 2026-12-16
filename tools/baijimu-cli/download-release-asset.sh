#!/usr/bin/env bash
set -euo pipefail

pinned_cli_version=$1
expected_sha256=$2
asset_name=$3
temporary_dir=$4
[[ "$pinned_cli_version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ && "$expected_sha256" =~ ^[0-9a-f]{64}$ &&
   "$asset_name" =~ ^[a-zA-Z0-9._-]+\.zip$ ]] || {
  echo "Invalid release coordinates" >&2
  exit 1
}
source "$(dirname "${BASH_SOURCE[0]}")/release-sources.env"
release_base_url="${BAIJIMU_CLI_RELEASE_BASE_URL:-${release_cdn}}"
source_url="${release_base_url}/v${pinned_cli_version}/${expected_sha256}/${asset_name}"
fallback_base_url="${BAIJIMU_CLI_RELEASE_FALLBACK_BASE_URL:-${release_origin}}"
fallback_url="${fallback_base_url}/v${pinned_cli_version}/${expected_sha256}/${asset_name}"
if [[ $# == 6 && "$5" == --market-origin ]]; then
  # Upgrade acceptance pins the exact market URL and forbids redirects.
  [[ "$6" == "$source_url" && "$source_url" == https://* && "$fallback_url" == https://* ]] || {
    echo "Market artifact does not match the pinned release source" >&2
    exit 1
  }
  echo "Downloading ${asset_name} from the public OSS release origin" >&2
  exec curl --disable -fsSL --max-redirs 0 --proto '=https' \
    --retry 3 --retry-all-errors --retry-delay 3 --connect-timeout 15 --max-time 120 \
    "${fallback_url}" -o "${temporary_dir}/${asset_name}"
fi
[[ $# == 4 ]] || { echo "Unexpected download arguments" >&2; exit 1; }
if ! curl -fsSL --retry 3 --retry-all-errors --retry-delay 3 \
  --connect-timeout 15 --max-time 600 \
  "${source_url}" -o "${temporary_dir}/${asset_name}"; then
  echo "Primary Baijimu CLI release download failed; retrying the immutable public OSS origin" >&2
  curl -fsSL --retry 6 --retry-all-errors --retry-delay 3 \
    --connect-timeout 15 --max-time 600 \
    "${fallback_url}" -o "${temporary_dir}/${asset_name}"
fi
