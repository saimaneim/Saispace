#!/usr/bin/env bash
# Builds the Linux x64 CLI and MCP inside an Ubuntu 20.04 container, so they
# run on glibc 2.31 (Debian 11, Ubuntu 20.04), and checks the result with the
# glibc guard. Packaging and archives stay in the release workflow.
#   scripts/build-linux-glibc.sh [out-dir]   # default: target/linux-glibc
# Image override: SAISPACE_LINUX_IMAGE (default ubuntu:20.04).
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
out="${1:-$root/target/linux-glibc}"
case "$out" in
  /*) ;;
  *) out="$root/$out" ;;
esac
image="${SAISPACE_LINUX_IMAGE:-ubuntu:20.04}"
target_dir="$root/target/linux-glibc-build"
cargo_cache="$root/target/linux-glibc-cargo"

command -v docker >/dev/null 2>&1 || {
  echo "build-linux-glibc: docker is required" >&2
  exit 1
}

# The image is public: pull it with an empty Docker config, so stale Docker Hub
# credentials on a runner cannot fail it with "unauthorized". If Docker Hub
# still refuses the default image, take the same official image from its
# public ECR mirror.
anonymous_pull() {
  local config
  config=$(mktemp -d)
  DOCKER_CONFIG="$config" docker pull -q "$1" >/dev/null
  local status=$?
  rm -rf "$config"
  return "$status"
}
if ! anonymous_pull "$image"; then
  if [ -n "${SAISPACE_LINUX_IMAGE:-}" ]; then
    echo "build-linux-glibc: cannot pull $image" >&2
    exit 1
  fi
  image="public.ecr.aws/docker/library/ubuntu:20.04"
  echo "build-linux-glibc: Docker Hub refused the pull, using $image" >&2
  anonymous_pull "$image"
fi

mkdir -p "$out" "$target_dir" "$cargo_cache"
out=$(cd "$out" && pwd)

# The workspace mount is read-only: cargo writes only to /target, and no
# root-owned file can appear in the checkout. The caches are host bind mounts
# and get chowned back to the caller inside the container.
# A linked worktree keeps its git metadata in the main checkout; mount that
# read-only at the same path so `sai --version` still stamps the commit.
git_mounts=()
common_dir=$(git -C "$root" rev-parse --path-format=absolute --git-common-dir 2>/dev/null || true)
case "$common_dir" in
  "" | "$root"/*) ;;
  *) git_mounts=(-v "$common_dir":"$common_dir":ro) ;;
esac

docker run --rm \
  ${git_mounts[@]+"${git_mounts[@]}"} \
  -e HOST_UID="$(id -u)" \
  -e HOST_GID="$(id -g)" \
  -e SAI_RELEASE_VERSION="${SAI_RELEASE_VERSION:-}" \
  -e CARGO_TARGET_DIR=/target \
  -v "$root":/work:ro \
  -v "$target_dir":/target \
  -v "$cargo_cache":/cargo \
  -v "$out":/out \
  -w /work \
  "$image" bash scripts/glibc-container-build.sh

# Same image, so this proves the loader resolves everything on glibc 2.31.
docker run --rm -v "$out":/glibc:ro "$image" /glibc/sai --version
