# Linux Flatpak packaging image for Symphony (x86_64 & aarch64).
# Used by `./scripts/package-linux.sh --flatpak --docker` on macOS or non-Linux hosts.
#
# Target:
#   - flatpak (linux/amd64 or linux/arm64): flatpak-builder + GNOME 51 SDK

FROM ubuntu:24.04 AS flatpak

ENV DEBIAN_FRONTEND=noninteractive

RUN apt-get update && apt-get install -y --no-install-recommends \
      bzip2 \
      ca-certificates \
      debugedit \
      elfutils \
      flatpak \
      flatpak-builder \
      git \
      patch \
      python3 \
      xz-utils \
    && rm -rf /var/lib/apt/lists/*

# Pre-install GNOME 51 runtime/SDK and Rust/Node extensions for the target container architecture
RUN flatpak remote-add --user --if-not-exists flathub https://dl.flathub.org/repo/flathub.flatpakrepo \
    && flatpak install --user -y --noninteractive flathub \
         org.gnome.Platform//51 \
         org.gnome.Sdk//51 \
         org.freedesktop.Sdk.Extension.rust-stable//26.08 \
         org.freedesktop.Sdk.Extension.node24//26.08

# Wrap bwrap to strip `--seccomp <fd>` inside the Docker builder so emulated `linux/amd64`
# builds on Apple Silicon don't fail with `prctl(PR_SET_SECCOMP) reported EINVAL`.
COPY bwrap-no-seccomp.py /usr/local/bin/bwrap-no-seccomp.py
RUN mv /usr/bin/bwrap /usr/bin/bwrap.real \
    && cp /usr/local/bin/bwrap-no-seccomp.py /usr/bin/bwrap \
    && chmod +x /usr/bin/bwrap

WORKDIR /workspace
