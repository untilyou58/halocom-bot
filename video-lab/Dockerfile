# Benchmark image for the planned auto video editing pipeline.
FROM python:3.11-slim-bookworm

ENV DEBIAN_FRONTEND=noninteractive PIP_NO_CACHE_DIR=1 PYTHONUNBUFFERED=1
RUN apt-get update && apt-get install -y --no-install-recommends \
      ffmpeg time procps espeak-ng fonts-noto-core fonts-dejavu-core fontconfig curl ca-certificates \
    && rm -rf /var/lib/apt/lists/*

# Be Vietnam Pro (OFL) for captions; Noto Sans stays as fallback if the fetch fails.
RUN mkdir -p /usr/share/fonts/truetype/bevietnam && cd /usr/share/fonts/truetype/bevietnam \
    && for w in Bold ExtraBold; do \
         curl -fsSL -o BeVietnamPro-$w.ttf "https://github.com/google/fonts/raw/main/ofl/bevietnampro/BeVietnamPro-$w.ttf" || true; \
       done \
    && find . -size -10k -delete; fc-cache -f

RUN pip install faster-whisper==1.1.1 edge-tts==7.4.2 jiwer==3.1.0 psutil==6.1.1 requests==2.32.3 num2words==0.5.14

ENV HF_HOME=/cache/hf
WORKDIR /lab
ENTRYPOINT ["python", "/lab/bench.py"]
