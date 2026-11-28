<p align="center"><img src="docs/icon.png" width="128" alt="Screenlet icon"></p>

<h1 align="center">Screenlet for GNOME</h1>

<p align="center">Secondary display solution for GNOME on Wayland using an Android tablet,<br>
featuring multi-touch and stylus support over USB-C or Wi-Fi.</p>

---

*Screenlet for GNOME* is the Linux host implementation of the Screenlet ecosystem. The client tablet runs [Screenlet Companion](https://github.com/DavideLoconte/Screenlet-companion). Alternative host implementations include [Screenlet for macOS](https://github.com/DavideLoconte/Screenlet-macos) and [Screenlet for Windows](https://github.com/DavideLoconte/Screenlet-windows), all communicating via the [Screenlet protocol](PROTOCOL.md).

The application is implemented in Rust, utilizing GTK 4, libadwaita, GStreamer, and Mutter's private D-Bus interfaces to establish virtual monitors without triggering interactive screen-sharing consent dialogs.

> [!NOTE]
> The current version is in development and prone to changes.

## Usage

1. Install the desktop package on the computer and [Screenlet Companion](https://github.com/DavideLoconte/Screenlet-companion) on the Android tablet.
2. Connect the tablet via a USB cable or ensure both devices reside on the same Wi-Fi network, then select **Connect** in the Screenlet window. On initial connection, verify that the six-digit verification code matches on both displays. If multiple tablets are connected over USB, each appears as a separate entry, allowing one active display session at a time.
3. Start or stop the session from the Screenlet window. Closing the application window allows Screenlet to continue running in the background. An automatic connection option can be enabled in settings to immediately start the display session upon connecting a paired tablet via USB.

The configuration window provides display settings consistent with the macOS and Windows clients: Extend or Mirror (selecting a specific host monitor), Resolution selection, Optimization presets (Lowest Latency, Balanced, or Sharpest), and Connection preference (Automatic, Wi-Fi, or Cable). The Advanced section allows manual configuration of refresh rate, video codec, bitrate, VBV buffer size, packet size, and keyframe interval, alongside real-time stage-by-stage latency diagnostics.

- **Multi-touch input.** Touch events are dispatched as native Wayland touch events, ensuring standard GNOME system gestures function smoothly with zero queuing delay.
- **Stylus support.** The S Pen operates as a genuine graphics tablet with pressure, tilt, and hover support mapped directly to the tablet's virtual display. This is managed by a small D-Bus-activated root helper service governed by polkit (granting access only to the active physical session without requiring a password). In the absence of the helper service, the pen falls back to driving the mouse pointer.
- **Wi-Fi Direct.** If no shared local network is available, a paired tablet can host its own Wi-Fi Direct group, which Screenlet can automatically join via NetworkManager.

## Installation

Pre-built packages are available on the [Releases](../../releases) page:
- `.rpm` packages for Fedora.
- `.deb` packages for Ubuntu (24.04 and later).

The package installs:
- The `screenlet` application binary.
- The `screenlet-pen-helper` service, accompanied by its D-Bus and polkit configuration files.
- A `udev` rule permitting non-root USB access to connected tablets.
- The GNOME Shell Quick Settings extension.

### Building from Source

To compile from source using the container environment specified in `Containerfile`:

```bash
cargo build --release && sudo tools/package.sh install
```

### System Requirements

- GNOME 46 or later on Wayland.
- A supported hardware video encoder. Screenlet attempts to initialize encoders in the following order of preference:
  1. Intel VA-API Low-Power H.264 encoder (`vah264lpenc`, from `gstreamer1-plugins-bad`).
  2. NVIDIA NVENC (`nvh264enc`).
  3. Intel Quick Sync Video (`qsvh264enc`).
  4. Standard Intel VA-API (`vah264enc`).

If no supported hardware encoder is detected, software encoding falls back to `x264enc` or `openh264enc`. HEVC is utilized when hardware acceleration is supported by both the host and the tablet.

## Latency Optimization

- **Frame capture**: Captured via Mutter's PipeWire stream synchronized to the tablet's refresh rate, with a single-frame buffer queue that drops outdated frames.
- **GPU format conversion**: Color space conversion and scaling are executed directly on the GPU (VA-API post-processing for Intel, CUDA for NVIDIA).
- **Encoder configuration**: Tuned for minimal encoding latency (NVENC preset P1 with ultra-low-latency tuning, VA-API fastest target usage, zero B-frames, and a single reference frame).
- **Packet transmission**: Sealed with AES-GCM into pre-allocated memory buffers (~0.5 µs per packet) and dispatched with a single system call per frame via `sendmmsg`, or packed into bulk USB transfers.
- **Congestion control and backpressure**: Frame encoding is throttled when pending network buffer queues exceed 60 ms of equivalent bitrate. Bitrate dynamically adapts based on feedback metrics reported by the tablet.

### Benchmarks

Measured on a reference workstation (Intel UHD Graphics 630 and NVIDIA GeForce GTX 1660 Ti, GNOME 50) at 1920×1200 @ 60 Hz prior to network transmission:

| Encoder Configuration | Conversion Delay | Encode Time | Total Pipeline Latency |
|---|---|---|---|
| NVENC H.264 (CUDA conversion) | 3.5 ms | 2.9 ms | 6.5 ms |
| NVENC HEVC (CUDA conversion) | 3.6 ms | 2.6 ms | 6.2 ms |
| NVENC H.264 (CPU conversion) | 2.9 ms | 3.8 ms | 6.9 ms |
| x264 (Software encoding) | 3.7 ms | 3.0 ms | 6.7 ms |

```bash
screenlet --bench 10 [mirror]           # Benchmark host-side pipeline latency (mirror: capture via Mutter)
screenlet --show-cable 20 [options]     # Stream to a USB-connected tablet with real-time latency logging
screenlet --show-wifi 20 [options]      # Stream over Wi-Fi (options: mirror, h264, hevc, latency, clarity, 60, 120, small, large, pattern)
SCREENLET_ENCODER=nvh265enc SCREENLET_ENCODER_PROPS="preset=p2" screenlet --bench 10
```

## Testing and Development

```bash
tools/dev.sh cargo test        # Run unit tests within a Fedora container (podman or DOCKER=docker)
tools/dev.sh tools/package.sh rpm
```

The test suite validates shared protocol test vectors (`vectors.json`), USB cable framing, dynamic bitrate adjustments, touch and stylus translation, and encryption overhead. Continuous integration builds RPM packages on Fedora and DEB packages on Ubuntu, publishing them upon tagging a `v*` release.

## Roadmap and Verification

Validation tasks for multi-device configurations:
- Single tablet: Verify device naming in the UI, Connect/Disconnect flows, and automatic reconnection on plug-in.
- Verify `screenlet --tablets` enumerates devices by product name and serial number without requiring elevated udev permissions.
- Multi-tablet support: Verify independent entry rows, selective connection via the UI, and targeted CLI invocation via `--show-cable 20 serial=SERIAL`.
- Multi-tablet session handoff: Verify that connecting a second tablet cleanly terminates the previous session and re-establishes state.
- Identical models: Disambiguate identical tablet models using the trailing characters of their serial numbers.
- SoC vendor validation: Test compatibility with MediaTek-based tablets (such as the Bigme HiBreak Pro), confirming `70-screenlet.rules`, USB framing, and decoder buffer constraints.
- Bandwidth scaling: Investigate bitrate reduction behavior under full-frame motion workloads across specific client decoders.

## License

Distributed under the [MIT License](LICENSE). Screenlet originated as a fork of [Plus One](https://github.com/GabrieleSantangelo/PlusOne) by Gabriele Santangelo.

## AI Disclosure

Much of this codebase was generated with the assistance of Anthropic's Claude model through Claude Code, under direct human architectural guidance, specification, and hardware verification.
