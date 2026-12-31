# Neolink Docker image build scripts
# Copyright (c) 2020 George Hilliard,
#                    Andrew King,
#                    Miroslav Šedivý
# SPDX-License-Identifier: AGPL-3.0-only

FROM docker.io/rust:slim-bookworm AS build
ARG TARGETPLATFORM
# Commit being built, shown in the startup log (see build.rs)
ARG NEOLINK_COMMIT=""
ENV NEOLINK_COMMIT=${NEOLINK_COMMIT}

ENV DEBIAN_FRONTEND=noninteractive
WORKDIR /usr/local/src/neolink
COPY . /usr/local/src/neolink

# Build the main program or copy from artifact
#
# We prefer copying from artifact to reduce
# build time on the github runners
#
# Because of this though, during normal
# github runner ops we are not testing the
# docker to see if it will build from scratch
# so if it is failing please make a PR
#
# arm64 kernels use 4K, 16K (Raspberry Pi 5, Apple Silicon) or 64K pages,
# so on arm64 jemalloc is built for 64K pages, which works on all of them.
#
# hadolint ignore=DL3008
RUN  echo "TARGETPLATFORM: ${TARGETPLATFORM}"; \
  if [ -f "${TARGETPLATFORM}/neolink" ]; then \
    echo "Restoring from artifact"; \
    mkdir -p /usr/local/src/neolink/target/release/; \
    cp "${TARGETPLATFORM}/neolink" "/usr/local/src/neolink/target/release/neolink"; \
  else \
    echo "Building from scratch"; \
    apt-get update && \
        apt-get upgrade -y && \
        apt-get install -y --no-install-recommends \
          build-essential \
          openssl \
          libssl-dev \
          ca-certificates \
          libgstrtspserver-1.0-dev \
          libgstreamer1.0-dev \
          libgtk2.0-dev \
          protobuf-compiler \
          libglib2.0-dev && \
        apt-get clean -y && rm -rf /var/lib/apt/lists/* ; \
    if [ "${TARGETPLATFORM}" = "linux/arm64" ] || [ "$(uname -m)" = "aarch64" ]; then \
      export JEMALLOC_SYS_WITH_LG_PAGE=16; \
    fi; \
    cargo build --release; \
  fi

# Runtime base: the small Debian packages the image keeps under dpkg's
# control. The GStreamer plugins and libraries are added by the stages below.
FROM debian:bookworm-slim AS runtime-base
# hadolint ignore=DL3008
RUN apt-get update && \
    apt-get upgrade -y && \
    apt-get install -y --no-install-recommends \
        ca-certificates \
        openssl \
        iputils-ping \
        jq \
        gstreamer1.0-tools \
        fontconfig-config \
        fonts-dejavu-core && \
    apt-get clean -y && rm -rf /var/lib/apt/lists/*

# Full GStreamer install, used only to collect the plugins neolink uses and
# the libraries they need (see docker/collect-runtime.sh). Debian's plugin
# packages pull in GTK, Mesa/LLVM and much more that neolink never loads.
# (gstreamer1.0-x provides the pango plugin used for the splash text.)
FROM debian:bookworm-slim AS gstreamer
# hadolint ignore=DL3008
RUN apt-get update && \
    apt-get upgrade -y && \
    apt-get install -y --no-install-recommends \
        libgstrtspserver-1.0-0 \
        libgstreamer1.0-0 \
        gstreamer1.0-plugins-base \
        gstreamer1.0-x \
        gstreamer1.0-plugins-good \
        gstreamer1.0-plugins-bad \
        gstreamer1.0-libav && \
    apt-get clean -y && rm -rf /var/lib/apt/lists/*
COPY docker/collect-runtime.sh /usr/local/bin/collect-runtime.sh
COPY --from=runtime-base /var/lib/dpkg/status /tmp/base-dpkg-status
COPY --from=build \
  /usr/local/src/neolink/target/release/neolink \
  /usr/local/bin/neolink
RUN sh /usr/local/bin/collect-runtime.sh \
      /usr/local/bin/neolink /tmp/base-dpkg-status /runtime

# Create the release container. Match the base OS used to build
FROM runtime-base
ARG TARGETPLATFORM
ARG REPO
ARG VERSION
ARG OWNER

LABEL description="An image for the neolink program which is a reolink camera to rtsp translator"
LABEL repository="$REPO"
LABEL version="$VERSION"
LABEL maintainer="$OWNER"

COPY --from=gstreamer /runtime/ /
COPY --from=build \
  /usr/local/src/neolink/target/release/neolink \
  /usr/local/bin/neolink
COPY docker/entrypoint.sh /entrypoint.sh
COPY docker/ha-addon-config.sh /usr/local/bin/ha-addon-config

# Check that every GStreamer element neolink can use is present and that
# the splash and talk pipelines work. This also writes the plugin registry
# into the image, so the first start does not have to scan the plugins.
RUN ldconfig && \
    chmod +x "/usr/local/bin/neolink" && \
    "/usr/local/bin/neolink" --version && \
    for element in \
        appsrc appsink queue queue2 fakesink \
        h264parse h265parse rtph264pay rtph265pay \
        aacparse faad avdec_aac adpcmdec adpcmenc \
        audioconvert audioresample audiotestsrc volume rtpL16pay \
        videotestsrc textoverlay jpegenc rtpjpegpay \
        decodebin avdec_h264 avdec_h265 \
        rtpbin udpsrc udpsink \
        autoaudiosrc pulsesrc wavparse; do \
      gst-inspect-1.0 --exists "$element" || \
        { echo "Missing GStreamer element: $element"; exit 1; }; \
    done && \
    if [ -n "$(gst-inspect-1.0 -b | grep -v '^Blacklisted files:\|^Total count: 0')" ]; then \
      gst-inspect-1.0 -b; exit 1; \
    fi && \
    gst-launch-1.0 -q videotestsrc num-buffers=1 \
      ! video/x-raw,width=896,height=512 \
      ! textoverlay text="Stream not Ready" font-desc="Sans, 32" \
      ! jpegenc ! rtpjpegpay ! fakesink && \
    gst-launch-1.0 -q audiotestsrc num-buffers=10 \
      ! audioconvert ! audioresample \
      ! audio/x-raw,rate=8000,channels=1 \
      ! volume volume=1.0 ! queue \
      ! adpcmenc blockalign=512 layout=dvi ! fakesink && \
    mkdir -m 0700 /root/.config/

# NEO_LINK_PORT is not set here: when set it overrides bind_port from the
# config file, so a default would hide the configured port.
ENV NEO_LINK_MODE="rtsp"

# Heartbeats of the parts of neolink, read by `neolink healthcheck`. In memory,
# as they are written every second.
ENV NEOLINK_HEALTH_DIR=/dev/shm/neolink-health
# Whether neolink still works. A camera that is offline is not a failure.
HEALTHCHECK --interval=30s --timeout=10s --start-period=60s --start-interval=5s --retries=3 \
  CMD ["/usr/local/bin/neolink", "healthcheck"]

CMD /usr/local/bin/neolink "${NEO_LINK_MODE}" --config /etc/neolink.toml
ENTRYPOINT ["/entrypoint.sh"]
EXPOSE 8554

