# Halocom AI auto-edit video worker (ffmpeg + faster-whisper on CPU + Claude).
FROM python:3.11-slim-bookworm

ENV DEBIAN_FRONTEND=noninteractive PIP_NO_CACHE_DIR=1 PYTHONUNBUFFERED=1 PYTHONDONTWRITEBYTECODE=1
RUN apt-get update && apt-get install -y --no-install-recommends \
      ffmpeg fonts-noto-core fontconfig curl ca-certificates tini \
    && rm -rf /var/lib/apt/lists/*

# Be Vietnam Pro (OFL) for captions; Noto Sans stays as fallback if the fetch fails.
RUN mkdir -p /usr/share/fonts/truetype/bevietnam && cd /usr/share/fonts/truetype/bevietnam \
    && for w in Bold ExtraBold; do \
         curl -fsSL -o BeVietnamPro-$w.ttf "https://github.com/google/fonts/raw/main/ofl/bevietnampro/BeVietnamPro-$w.ttf" || true; \
       done \
    && find . -size -10k -delete; fc-cache -f

COPY requirements.txt /app/requirements.txt
RUN pip install -r /app/requirements.txt

WORKDIR /app
COPY vw/music.py /app/vw/music.py
RUN touch /app/vw/__init__.py && python -m vw.music /app/music
COPY worker.py /app/
COPY vw /app/vw
COPY tests /app/tests

ENV MEDIA_DIR=/media WHISPER_CACHE=/models MUSIC_DIR=/app/music HF_HUB_DISABLE_TELEMETRY=1
ENTRYPOINT ["/usr/bin/tini", "--"]
CMD ["python", "/app/worker.py"]
