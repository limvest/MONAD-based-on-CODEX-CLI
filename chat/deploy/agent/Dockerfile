# The machine the bot's agent works in: one container per user, made from this image.
#
#   docker build -t monad-agent:latest deploy/agent
#
# The gateway starts each sandbox read-only, as the user below, without capabilities
# and (unless AGENT_NETWORK=internet) without any network. Only /workspace, a volume
# per user, and /tmp are writable, so the home folder lives inside the workspace:
# what the agent installs with pip or npm stays with the user's files.
# BASE can point at a registry mirror when Docker Hub is rate-limiting you.
ARG BASE=debian:bookworm-slim
FROM ${BASE}

RUN apt-get update \
 && apt-get install -y --no-install-recommends \
      bash ca-certificates coreutils procps psmisc findutils file less tree bc \
      git curl wget jq ripgrep zip unzip xz-utils bzip2 sqlite3 \
      python3 python3-pip python3-venv python3-dev \
      nodejs npm build-essential \
      imagemagick ffmpeg pandoc \
      fonts-dejavu-core fonts-noto-cjk locales \
 && rm -rf /var/lib/apt/lists/*

RUN useradd --uid 1000 --create-home --shell /bin/bash agent \
 && mkdir /workspace && chown agent:agent /workspace

ENV HOME=/workspace/.home \
    PATH=/workspace/.home/.local/bin:/workspace/.home/.npm-global/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin \
    NPM_CONFIG_PREFIX=/workspace/.home/.npm-global \
    NPM_CONFIG_UPDATE_NOTIFIER=false \
    PIP_BREAK_SYSTEM_PACKAGES=1 \
    PIP_DISABLE_PIP_VERSION_CHECK=1 \
    PYTHONUNBUFFERED=1 \
    LANG=C.UTF-8 \
    TERM=dumb

USER agent
WORKDIR /workspace
CMD ["sleep", "infinity"]
