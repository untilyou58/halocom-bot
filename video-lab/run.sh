#!/usr/bin/env bash
# Run the benchmark in Docker. Extra args go to bench.py, e.g. ./run.sh --steps synth,normalize
# GPU (optional, short): GPU=1 ./run.sh --steps asr_gpu
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd -W 2>/dev/null || pwd)"
gpu=()
[ "${GPU:-0}" = "1" ] && gpu=(--gpus all)
MSYS_NO_PATHCONV=1 docker run --rm --name "videolab-run-$$" "${gpu[@]}" \
  -e HOST_NOTE="${HOST_NOTE:-}" -e HF_HUB_DOWNLOAD_TIMEOUT=60 \
  -v "$here:/lab" -v videolab_cache:/cache \
  -v "$here/../.env:/secrets/.env:ro" \
  videolab:latest "$@"
