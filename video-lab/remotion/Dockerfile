# Remotion render benchmark (optional step i). Build context: video-lab/remotion
FROM node:20-bookworm
RUN apt-get update && apt-get install -y --no-install-recommends time python3 \
      libnss3 libdbus-1-3 libatk1.0-0 libgbm-dev libasound2 libxrandr2 libxkbcommon-dev libxfixes3 \
      libxcomposite1 libxdamage1 libatk-bridge2.0-0 libpango-1.0-0 libcairo2 libcups2 fonts-noto-core \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /app
COPY package.json ./
RUN mkdir -p /app/fonts && curl -fsSL -o /app/fonts/BeVietnamPro-ExtraBold.ttf https://github.com/google/fonts/raw/main/ofl/bevietnampro/BeVietnamPro-ExtraBold.ttf
RUN npm install --no-audit --no-fund && npx remotion browser ensure
COPY src ./src
COPY bench_remotion.py ./
ENTRYPOINT ["python3", "/app/bench_remotion.py"]
