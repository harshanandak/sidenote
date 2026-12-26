# Service roles and Linux build

Build the service without desktop dependencies:

```sh
cargo build --locked --target x86_64-unknown-linux-gnu --no-default-features --features server,dev
cargo clippy --locked --target x86_64-unknown-linux-gnu --no-default-features --features server,dev -- -D warnings
```

Keep `dev`. A build without it is a Stable build, which refuses the Server and Hub roles
and the `--server`, `--speech-worker`, `--speech-port`, `--mcp-access`, `--cpu-models` and
`--ops` flags. Add `asr-runtime` for a build that transcribes speech.

`desktop` is on by default. It owns Rune and wgpu. `ui-kit` requires `desktop`.
A Full-role device built with `desktop` can open the Linux UI in a supported graphical
session. See [Linux desktop launch](linux-desktop.md) for build and runtime requirements.
If execution reaches the desktop entry in a build without `desktop`, it reports
`UNAVAILABLE_ON_PLATFORM`. The desktop entry also rejects non-Full roles.
Windows retains its desktop and ASR builds. The checked-in
Cargo target remains Windows GNU; select `--target x86_64-unknown-linux-gnu` when building on Linux.
Windows build and packaging scripts select `1.101.0-x86_64-pc-windows-gnu` and
`--target x86_64-pc-windows-gnu` explicitly; the root toolchain retains the Windows GNU pin. Set `RUSTUP_TOOLCHAIN=1.101.0` on Linux.

Start an isolated service with one of the persisted device roles:

```sh
./target/x86_64-unknown-linux-gnu/debug/sidenote --server --device-role server --data-dir /absolute/private/data
```

`sidenote serve` invokes the same service lifetime as `--server` and keeps the same
Stable refusal, device-role gating, process lock and shutdown behavior. Pass
`--device-role server` or `--device-role hub` (or persist that role in `device.json`);
Linux network MCP is started only for the `server` and `hub` roles. The HTTP MCP
listener binds loopback only (`127.0.0.1:<port>`, default `6791`, override `--mcp-port`).
Expose it only through a private tunnel such as Tailscale, cloudflared, or OpenCode Open
Tunnel; forwarded headers (`X-Forwarded-Host`, `X-Forwarded-For`, `Forwarded`) are never
trusted and `Origin` headers are rejected.

Issue short-lived session grants locally on the host:

```sh
sidenote --mcp-access grant NAME /absolute/token/path all --ttl 3600
sidenote --mcp-access grant NAME /absolute/token/path project:alpha --caps meetings:read,tasks:propose --ttl 1800
sidenote --mcp-access revoke NAME
```

Scoped session grants default to proposals-only (`tasks:propose`) with a 1-hour TTL
(maximum 24 hours). Scoped grants issued before this change lack `capabilities` and
`expires_at_ms`; they fail closed and must be reissued. Explicit capabilities are
`meetings:read`, `transcripts:read` and `tasks:propose`. Unknown capabilities, missing
expiry, elapsed expiry, and revoked tokens fail closed on both discovery and invocation. `meetings:read` allows meeting-only tools
(`list_meetings`, `search_meetings`, `get_meeting` without `tasks` or `transcript` parts,
and `meeting://` resources). No grant allows `live_transcript`: it is
never listed or served over the network or by the hub. Without `transcripts:read`, `transcript_slice` and
`get_meeting` transcript parts are denied, `fetch` is denied on `meetings:read`, and
`search_meetings` excludes transcript and task bodies. `tasks:propose` queues pending
proposals via `propose_task` without mutating live tasks, exposing catalog warnings or
meeting existence, or mapping to `propose_memory`. Review queued proposals locally on the
host (never over MCP):

```sh
sidenote --task-proposals list
sidenote --task-proposals accept ID
sidenote --task-proposals reject ID
```

`list` outputs JSON containing pending proposal details. Only explicit `accept` creates a
`ManualTask` via `TaskStore`; both `accept` and `reject` remove the entry from the queue
to free capacity. Host, runner, credential and admin configuration are never exposed over
MCP. Speech grants (`grant NAME /abs/path speech`
and `revoke NAME speech`) remain separate and reject scope, capability and TTL options.

`--device-role full|server|hub` updates the device-local `device.json` while preserving
the device identity. Existing configurations default to `full`. Restart after changing
the role. Ordinary launches of `server` and `hub` run the service without a window.
On Windows, Full `--listen` and `--server` use the dev.19 listener without opening
its desktop. Server and Hub use the supervisor; its relay/journal duties skip Full.
Legacy config reads remain unchanged. They briefly hold `local/config.lock`, and
`Config::overlay_profile` can still open a relay Preview retained by the process-wide
registry in `relay_preview::get`. That inherited F1 writer-lock path remains unresolved
by decision; these fixes remove only the supervisor's additional ownership.
A missing device.json uses Full without logging or creating device identity.
A locked, unreadable or invalid device file logs one fixed fallback message and
runs as Full. Explicit one-shot commands remain available.
The local configuration and `local/` must stay excluded from file synchronization.

| Role | Service | Desktop | Processing |
| --- | --- | --- | --- |
| Full | Windows dev.19 listener; no relay/journal duties | Windows or Linux with a desktop build and session | Configured backends |
| Server | Ordinary launch or `--server` | Never | Configured backends |
| Hub | Ordinary launch or `--server` | Never | Disabled |

The Full listener checks `service::ui_allowed()` before starting the icon monitor.
It requires Full, a desktop build and a desktop session. Server and Hub never start
the icon. The icon module is compiled only on Windows with `desktop`; a server-only
build excludes it entirely.

The Server and Hub supervisor holds a device-local process lock, reconciles transported
journals every 30 seconds and, on Windows, owns an enabled relay session. Relay is not yet
available on Linux. Windows also runs the
existing listener, completion watcher and processing queues. Missing Hex leaves Hex features unavailable;
it does not stop reconciliation. Hub skips Hex and processing. Status uses fixed labels
without paths, meeting identifiers, content or transport errors. SIGTERM on Unix and
Ctrl+C stop workers, disconnect relay and release locks. Windows child jobs are closed
and child processes are reaped on service shutdown. For every Windows role, an
independent 250 ms stop-marker watcher exits the listener before the updater's
8 second wait, without waiting for catch-up or worker joins. Velopack callbacks run
for every Windows role, including builds without desktop features.

MCP keeps the existing local stdio transport. Launch the same binary with `--mcp` from
an MCP client. The service status line names only this transport (`mcp=stdio`). On Linux,
Server and Hub also run the token-protected loopback listener described above; see
[MCP and operations](linux-operations.md). It has not been qualified with a phone.

On Linux, data defaults to `$XDG_DATA_HOME/sidenote` or `~/.local/share/sidenote`.
XDG configuration and state roots have separate helpers. Relative XDG roots are ignored.
On Linux an explicit data directory also isolates default Hex and peer paths.
Windows keeps the dev.19 Hex/captures defaults; set explicit meeting/capture overrides
for isolated Windows work. Explicit meeting and peer directory overrides take precedence.
Linux writes use private files, pinned directory descriptors, no-follow opens, atomic replacement and nonblocking `flock`.

Linux supports encrypted relay identities, bounded sync/notes/routing subprocesses and
native CLI executable discovery. Legacy PowerShell scripts and automatic updates remain
unavailable on Linux. The [desktop guide](linux-desktop.md) lists the supported UI
operations and platform limits. Syncthing remains an external transport.

## Linux step 2: identity and workers

Server and Hub provision/reload the local relay identity before starting background work.
The public device id remains nonsecret `device.json` metadata; signing and group keys use
ChaCha20-Poly1305 envelopes in `local/relay/replica.sqlite`. The database and lock files are
0600 and their directory is 0700. Windows still uses DPAPI and Windows jobs.

The master encryption key uses an explicitly supplied `CREDENTIALS_DIRECTORY/sidenote-key`
first. It must contain exactly 32 bytes, owned by the service uid, with no group/other
permissions; its directory must also be private. systemd provides 0400/0500 runtime
credentials, stricter than 0600/0700. Symlink credential files/directories are rejected.
An invalid credential fails closed without trying another provider. No key is logged.

Otherwise a session bus and unlocked Secret Service keyring are required. Install
`libsecret-1-0` and a Secret Service provider (for example GNOME Keyring). Sidenote calls
libsecret's synchronous lookup/store API using the schema `org.sidenote.Identity`,
attributes `application=sidenote` and a stable `install` attribute, storing a random master key in the default persistent
collection on first use. Cargo.lock contains no libsecret/keyring client crate, so the
small FFI adapter loads libsecret at runtime. A private provider lock serializes initial
creation across processes. No session keyring means an explicit startup failure; no
plaintext or newly generated substitute key is used to decrypt an existing identity.
These calls can prompt the owner to unlock the desktop keyring. For an unattended host,
use the credential provisioning below instead.

Notes, routing and native CLI helpers require a systemd user service with delegated
memory, pids and CPU controllers. Otherwise helper construction returns the fixed
`UNAVAILABLE_ON_THIS_LINUX_SETUP` error; no uncontained helper is executed.
Each worker runs in a transient Type=exec service under a fresh 512 MiB, 32-task,
one-CPU slice. Nested helper slices are children of the owning worker's slice, so
the outer budget accounts for the entire tree. A guardian in the service watches
pidfds for both the owning process and its launcher, checks PID start times, and
exits when either disappears or when the real worker exits. KillMode=control-group
and KillSignal=SIGKILL then kill all forked descendants, even after setsid.
The 120-second wall deadline kills the complete service; RuntimeMaxSec supplies an
independent manager-enforced deadline. This replaces an aggregate CPU-seconds
counter: every tree gets at most 120 seconds of wall time at one CPU. The existing
per-process 512 MiB address-space/120 CPU-second rlimits, core suppression,
no-new-privileges and PDEATHSIG remain additional protection. The main service is
a child subreaper; it kills/reaps adopted proxies and remaining orphans at shutdown.
The main unit's 1 GiB cap applies to that unit; separate worker slices have their
own aggregate caps. The sync-only worker retains its narrower non-forking path.

SQLite state ancestors must be root/current-user owned and not group/other
writable. A root-owned sticky directory is accepted only when its immediate next
hop is a non-writable user-owned directory (for example /tmp/private-user-dir).
Symlink ancestors are rejected. The final store directory must already be private;
Sidenote does not chmod an unsafe path into apparent safety. SQLite uses NOFOLLOW,
and the backend fstats the actual open database/WAL/SHM descriptors through procfs,
requiring owned regular 0600 files. Missing procfs verification fails closed.

Secret Service uses an additional stable nonsecret install attribute, SHA-256 of
the validated canonical provider-directory path. Its namespace matches that
directory's provider.lock. Different XDG roots cannot replace each other's keys;
an existing item is only read, never rewritten. Creation is confirmed by a second
lookup while the lock is held. This prerelease namespace change does not migrate
old app-only keyring items: restore/re-enroll test state deliberately rather than
silently substituting a key. Lock acquisition and lookup/store share a five-second
initialization deadline. A live cancellation thread drives GCancellable and SIGTERM
cancels initialization. Failure exits nonzero with a fixed action to unlock the
keyring or provision systemd-creds; it never creates a fallback key or plaintext.
The informational loginctl probe runs once in a separate execution context with
null stdin, rlimits/PDEATHSIG, a two-second deadline, explicit kill/reap and a cached
unknown result on failure. It never runs inside the supervisor loop.

The pinned Windows ONNX DLL is unchanged. Linux pins one runtime: `lib/libonnxruntime.so`
(27,026,609 bytes, SHA-256 `4b3607ae...b566e`) from the sherpa-onnx v2.0.1 linux-x64 shared
no-TTS release (tarball 25,289,904 bytes, SHA-256 `b3b095f6...67b2`). `asr::initialize`
reads the file once, checks size and hash, copies those bytes into a sealed `memfd`
(no write, grow, shrink or further seals), `dlopen`s `/proc/self/fd/N`, and only then
probes `OrtGetApiBase` and API 22. Any other `libonnxruntime.so` is refused with
`ONNX Runtime integrity check failed`. The service needs `/proc/self/fd` and `memfd_create`;
neither has been checked inside the service's private namespace yet. The library is not
shipped or fetched by the server; the operator supplies an absolute path. The load is
proved on the test box through `asr::initialize` and one Silero frame (class
`asr::onnx::linux_tests`). Silero VAD (`Silero::load`, `Silero::push`) and Anuvani language
ID (read once, hashed, loaded from those same bytes) now run on Linux with this runtime;
the test process high-water mark was VmHWM 462,984 kB after one load and five seconds of audio.
Batches and the native Hindi/Telugu entry now compile on Linux. The speech worker uses
`sidenote-linux-worker --speech`, the existing user-service cgroup check, private
PID/user/network namespaces and parent-death checks. It refuses a missing launcher,
non-user-service ownership or an unbounded cgroup.
The unattended worker retains its ordinary 512 MiB, 32-task and one-CPU budget.
`sidenote-speech@.service` launches only the speech lifetime in the separate
`sidenote-speech-worker.service` user service, with 1 GiB, 64 tasks and one CPU.
Speech admission requires that exact unit and those finite ceilings; ordinary
helpers retain their existing admission. The speech template copies the unattended
template's hardening. The outer credential launcher remains at 1 GiB/64 tasks.
The Server role selects its speech-only lifetime with `--speech-port PORT` (0 chooses an ephemeral port); the packaged speech service defaults to loopback port 6792. `--speech-host box.tail-name.ts.net` makes the host also accept requests addressed to that name, with or without `:443`. The `SIDENOTE_SPEECH_HOST` environment variable does the same; empty counts as unset. Both get the same check, an invalid name in either stops the service, and the flag wins if both are set. The name does not open another address or add HTTPS. Issue and revoke a separate token with `--mcp-access grant NAME /absolute/token speech` and `--mcp-access revoke NAME speech`. Existing grants remain MCP-only. Speech tokens have no expiry. `GET /v1/host` reports the hash-checked runtime probe (`--runtime-library PATH`, or the adjacent library); `ready` describes that runtime only. It also reports `speech_jobs` and `session_retirement` as `true`, and the number and length of unfinished pieces. `languages` and `models` list Hindi or Telugu only when the runtime is ready and both Silero VAD and that language's model are installed. `language_detection_model` says whether `anuvani-lid-int8` is installed. Requests have 8 slots, 32 connections, a 2-second header deadline, a 5-second handler/body deadline, a 10-second connection deadline and a 10,000,000-byte body cap. An event stream is exempt from the 10-second deadline; it closes after 60 seconds without a successful write.

Speech jobs use these routes, each with the speech token:

| Route | Use |
| --- | --- |
| `POST /v1/sessions` | Open a session |
| `PUT /v1/sessions/{session}/pieces/{piece}` | Upload one WAV piece |
| `GET /v1/sessions/{session}/pieces/{piece}` | Read one piece's state |
| `POST /v1/sessions/{session}/finish` | Say how many pieces there are |
| `GET /v1/sessions/{session}/events` | Follow results as server-sent events |
| `DELETE /v1/sessions/{session}` | Delete a session once every uploaded piece has finished; otherwise it answers `409` |

The packaged `sidenote-speech@.service` takes `SIDENOTE_SPEECH_HOST` from `/etc/sidenote/speech-UID.env`. Without that file it answers only requests addressed to its loopback address. Reaching it from another device needs the name and an HTTPS proxy on the host; see [Private remote speech over Tailscale HTTPS](#private-remote-speech-over-tailscale-https). That setup has not been tested on a real host.

The speech child's address-space rlimit is 4 GiB, CPU rlimit 120 seconds, core limit
zero, with no-new-privileges and nice +10. The existing namespace launcher's
120-second wall deadline still applies. Cgroup memory bounds resident memory;
the larger address-space ceiling allows ONNX's mappings and thread stacks.
A controller cancels and reaps the launcher on cancellation, error, timeout or Drop;
namespace PID 1 death kills its remaining descendants. Cleanup waits at most 500 ms
in the caller and keeps ownership in the controller if reaping takes longer.
The public Hindi qualification is `cargo test --no-default-features --features
server,asr-runtime --target x86_64-unknown-linux-gnu --test linux_native_worker --
--ignored --test-threads=1 --nocapture`, under a bounded systemd user service, with
`SIDENOTE_L4_RUNTIME` naming the pinned absolute L1 library. It downloads and hashes
the catalogue Hindi graph/tokens and two pinned public Common Voice Hindi MP3s,
converts those test inputs with contained `/usr/bin/ffmpeg`, and checks both real
native replies and an inference killed mid-run. Telugu shares the launcher and
loader but has no real-model qualification in this lane.
`sidenote --cpu-models verify ID --runtime-library /abs/libonnxruntime.so` prints the
version the library reports (`runtime=onnxruntime-<version>-linux-x64-api22 loaded`);
without the flag the status line says `not-loaded` and names the pin.

## Private remote speech over Tailscale HTTPS

**Not tested on a real host yet.** These steps come from the code, the packaged unit
and Tailscale's documentation. Nobody has run the full setup, so do not treat it as
supported. Use synthetic audio until you have checked it on your own host.

The Windows app accepts only an `https://` address with no path. The speech host speaks
plain HTTP on `127.0.0.1:6792` and has no option to bind another address. Tailscale Serve
joins the two inside your tailnet. Never use `tailscale funnel` for this port: Funnel
publishes it to the internet. Tailscale access rules also apply to Serve; let only your
own devices reach this host on port 443. People you share the machine with can reach it
unless those rules stop them.

You need systemd, Tailscale 1.52 or later on both devices, and an account reserved for
Sidenote. In these examples `1234` is that account's numeric uid and
`speech-box.tail-name.ts.net` is the host's full tailnet name. Run the host commands in
one shell, because later steps reuse `uid`, `name` and `token_file`.

### 1. Install the host

Build with `dev` and `asr-runtime`. Without `dev` the binary refuses to run as a server.
Without `asr-runtime` it answers but cannot transcribe.

```sh
uid=1234
RUSTUP_TOOLCHAIN=1.101.0 cargo build --release --locked --no-default-features --features server,dev,asr-runtime --target x86_64-unknown-linux-gnu
sudo bash packaging/install-linux-server.sh "$uid" target/x86_64-unknown-linux-gnu/release
```

Create `/etc/credstore.encrypted/sidenote-1234` with the `systemd-creds` command in
[Install a user service](#install-a-user-service-with-headless-credentials), using this
uid. The unit does not start without it. Do not replace a credential already in use.

The installer does not include the ONNX library. Put the pinned one beside the binary:

```sh
archive=sherpa-onnx-v2.0.1-linux-x64-shared-no-tts
work=$(mktemp -d)
curl --fail --location --output "$work/$archive.tar.bz2" "https://github.com/k2-fsa/sherpa-onnx/releases/download/v2.0.1/$archive.tar.bz2"
echo "b3b095f619059d54914027ff38f8a0a132ea3bbc5df32a212a9743a8bd1467b2  $work/$archive.tar.bz2" | sha256sum --check &&
  tar -xjf "$work/$archive.tar.bz2" -C "$work" "$archive/lib/libonnxruntime.so" &&
  sudo install -m 0644 "$work/$archive/lib/libonnxruntime.so" /usr/local/libexec/sidenote/
```

### 2. Start it on loopback and add models

```sh
sudo systemctl enable --now "sidenote-speech@$uid.service"
for model in silero-vad indicconformer-hi-ctc indicconformer-te-ctc anuvani-lid-int8; do
  sudo -u "#$uid" /usr/local/libexec/sidenote/sidenote --data-dir "/var/lib/sidenote-$uid/state" --cpu-models fetch "$model" || break
done
curl --include http://127.0.0.1:6792/v1/host
```

`silero-vad` is always needed. Leave out the Hindi (`hi`) or Telugu (`te`) model if you do
not use that language. `anuvani-lid-int8` tells languages apart, so it is needed when the
app has more than one meeting language, including English. Without it, an app with
more than one meeting language sends no meeting audio to the host, and Settings says so.
The last command should answer `401`, because it sends no token.
If it cannot connect, read `sudo journalctl -u "sidenote-speech@$uid.service"`.

### 3. Turn on Tailscale HTTPS

On the DNS page of the Tailscale admin console, turn on MagicDNS and HTTPS certificates.
This publishes the machine name and tailnet name in a public certificate log, so rename
the machine first if its name is sensitive. The name does not give anyone access.

```sh
sudo tailscale serve status
sudo tailscale serve --bg --https=443 http://127.0.0.1:6792
sudo tailscale serve status
```

If the first command shows that port 443 is already in use, stop: the second command would
change what it serves. Use port 443 only, because the speech host refuses a tailnet name
with any other port. With `--bg`, Serve comes back after a reboot. The output shows the
`https://` address; its host name is the name to use in the next step.

### 4. Allow that name on the host

Put the name in a settings file for this uid. The packaged unit reads it, and installing a
newer version does not touch it:

```sh
name=speech-box.tail-name.ts.net
sudo install -d -m 0755 /etc/sidenote
echo "SIDENOTE_SPEECH_HOST=$name" | sudo tee "/etc/sidenote/speech-$uid.env"
sudo systemctl restart "sidenote-speech@$uid.service"
```

Use the lowercase name only: no `https://`, port or final dot. It must end in `.ts.net`.
With any other name the service does not start, and its journal says `SPEECH_HOST_INVALID`.
Without the file, or with nothing after the `=`, the host answers only to its loopback address.

After a few seconds, check that the host took the name:

```sh
curl --include --header "Host: $name" http://127.0.0.1:6792/v1/host
```

It should answer `401`, because it accepts the name but got no token. A `403` means the name
did not reach it: check the file's own name and the spelling of the setting.

**If you followed an older version of this guide**, you have a drop-in that repeats the
unit's whole command. It hides changes to the packaged unit, and its name is used instead of
the one in the settings file. Install the current version, write the settings file above, then
remove the drop-in:

```sh
sudo rm -- "/etc/systemd/system/sidenote-speech@$uid.service.d/speech-host.conf"
sudo systemctl daemon-reload
sudo systemctl restart "sidenote-speech@$uid.service"
```

### 5. Create a token and check the host

```sh
token_file="/var/lib/sidenote-$uid/state/laptop.token"
sudo -u "#$uid" /usr/local/libexec/sidenote/sidenote --data-dir "/var/lib/sidenote-$uid/state" --mcp-access grant laptop "$token_file" speech
sudo sh -c 'printf "Authorization: Bearer "; cat "$1"' sh "$token_file" |
  curl --silent --show-error --header @- "https://$name/v1/host"
```

Keep `--data-dir` before `--mcp-access`. The token goes into a new private file; the host
keeps only its digest. The second command passes the token through a pipe, so it does not
appear in a command line. Never type the token into a command, put it in a unit or
environment file, or commit it. Speech tokens do not expire: they work until you revoke
them or grant the same name again.

The reply should contain `"speech_jobs":true`, `"session_retirement":true` and
`"state":"ready"`, and list your languages under `asr`. `needs-download` means the ONNX
library is missing; restart the service after adding it. A `403` means the request's host
name does not match step 4. Tailscale's pages do not say that Serve passes the original
host name through, so check this first if the loopback address works and this one does not.

### 6. Connect the Windows app

1. On the PC, with Tailscale connected, run
   `curl.exe --include https://speech-box.tail-name.ts.net/v1/host`. It should answer
   `401`. A device outside your tailnet should not be able to connect at all.
2. Move the token to the PC through a private channel, such as a password manager.
3. Open **Settings > Recording > Engine > Speech host**. Enter the `https://` address in
   **Host address** and the token in **Device token**. Windows protects the saved token
   with DPAPI.
4. Press **Allow status checks**. The card should say **Host ready**. This means
   the host found the right library, not that it has transcribed anything. If it adds that
   the language model is missing, go back to step 2.
5. To send audio, enter the token again, because the field clears after each save, and
   press **Allow audio uploads**.
6. Delete the host's copy: `sudo rm -- "$token_file"`.
7. Record a short synthetic meeting. The card shows how many audio windows were sent and
   how many the host finished.

Uploads cover only meetings that start after you allow them. The app sends audio only when
the meeting languages are English, Hindi or Telugu, at least one is Hindi or Telugu,
language mode is automatic, and the host lists every Hindi or Telugu language you chose.

### Limits

- **Turning uploads off does not cancel work.** **Stop audio uploads**, **Clear host** and
  revoking the token stop new requests only. The host still processes audio it has already
  accepted, and carries on after a restart
  ([#1740](https://github.com/harshanandak/sidenote/issues/1740)).
- Audio and results can stay on the host. The app asks the host to delete a session when
  its work is done, but it cannot ask after uploads are off, the host is cleared or the
  token has changed. The host refuses to delete a session with unfinished audio, and it
  has no expiry or cleanup of its own. The files are plain audio and text under
  `/var/lib/sidenote-UID/state/local/speech`.
- The host transcribes Hindi and Telugu. It returns no text for English.
- The host works on one audio piece at a time. It holds four unfinished pieces in all and
  two per token, and keeps at most 128 sessions. Leftover sessions count toward that limit.
- The host allows five seconds to receive and store each piece. A full five-minute window
  is about 9.6 MB, so a slow connection can fail; it needs roughly 16 Mbit/s.
- Only the Windows app can send audio to a speech host.

### Undo it

1. In the app, press **Stop audio uploads**, then **Clear host**.
2. On the host, remove access and the proxy, stop the service, then remove the host name:

```sh
sudo -u "#$uid" /usr/local/libexec/sidenote/sidenote --data-dir "/var/lib/sidenote-$uid/state" --mcp-access revoke laptop speech
sudo tailscale serve --https=443 off
sudo tailscale serve status
sudo systemctl disable --now "sidenote-speech@$uid.service"
sudo rm -- "/etc/sidenote/speech-$uid.env"
```

If you still have the drop-in from an older version of this guide, also run the first two
commands at the end of step 4.

Do not use `tailscale serve reset` unless you want to remove everything this machine serves.
Stopping the service leaves its audio and results in place, and unfinished work starts again
if you start it again. To delete them for every connected device, keep the service stopped
and run `sudo rm -r -- "/var/lib/sidenote-${uid:?}/state/local/speech"`. This cannot be
undone. The public certificate log entry stays.

Tailscale commands follow its [Serve](https://tailscale.com/docs/features/tailscale-serve),
[serve command](https://tailscale.com/docs/reference/tailscale-cli/serve) and
[HTTPS](https://tailscale.com/docs/how-to/set-up-https-certificates) pages.

## Install a user service with headless credentials

Build and install as the unprivileged service owner. The installer maps the current
username to its numeric UID and installs a system-manager drop-in for
`user@UID.service` with After/Wants on `sidenote-credentials@UID.service`.
It starts the broker before starting the current session's Sidenote; it does not
restart an already running user manager or interrupt other user services.

```sh
RUSTUP_TOOLCHAIN=1.101.0 cargo build --release --locked --no-default-features --features server,dev --target x86_64-unknown-linux-gnu
owner=$(id -un)
uid=$(id -u "$owner")
sudo install -d -m 700 /etc/credstore.encrypted
# Run once for a new identity. Do not replace a credential used by existing state.
sudo test ! -e "/etc/credstore.encrypted/sidenote-$uid" || exit 1
head -c 32 /dev/urandom | sudo systemd-creds encrypt --with-key=host --name=sidenote-key - "/etc/credstore.encrypted/sidenote-$uid"
sudo chmod 600 "/etc/credstore.encrypted/sidenote-$uid"
bash tools/install_linux_user_service.sh target/x86_64-unknown-linux-gnu/release
```

Both units use Type=exec, so ordering includes credential/exec setup. Both disable
permanent start-rate exhaustion with StartLimitIntervalSec=0 and retry on failure.
A delayed or failed broker therefore cannot permanently strand the consumer after
five attempts. The explicit user@UID dependency is required for lingering boot;
ordering against systemd-user-sessions.service alone is insufficient.

The root-managed credential broker is for systemd 255, whose user manager cannot directly
decrypt host-key credentials. It decrypts into systemd's private runtime credential store
and the user manager copies the credential into the service's private runtime store.
The broker orders the mapped user manager explicitly; linger lets the user manager start at boot
and survives logout/screen-off. On newer systemd versions with user-scoped encrypted
credentials, `LoadCredentialEncrypted` in the user unit can replace this broker after the
owner qualifies that configuration. `--with-key=host` protects disk copies with the host
key; root or a full-disk compromise can recover it. TPM sealing can strengthen that policy,
but was not qualified here. Use encrypted disks for stronger offline protection.

The service restarts on failure, limits its main cgroup to 1 GiB and one CPU, caps tasks,
stops its cgroup on shutdown, and logs `linger=enabled|disabled|unknown` along with fixed
service status. To use Hub add `ExecStart=` then `ExecStart=%h/.local/bin/sidenote --server
--device-role hub` in a user drop-in. Neither role loads UI/GPU dependencies in a server
build. The service's identity is persistent independently of relay enablement.

Backup the encrypted credential, the host credential key through an approved secure backup,
and local replica together. Losing the master key requires re-enrollment; changing it
without re-encrypting existing envelopes makes the identity unavailable. Stop both services
before restoring a matched backup. To uninstall: disable/stop the user service, then the
credential broker and remove its user@UID.service drop-in followed by systemctl daemon-reload. Disable linger only if no other user service needs it. Keep identity and
credentials until the owner has decided on recovery; uninstall never deletes them.

The synthetic process proof is `tools/prove_linux_server.py target/x86_64-unknown-linux-gnu/debug/sidenote`.
It uses temporary data and XDG directories, unsets both display variables, checks
`/proc` mappings and device handles, measures RSS, checks role persistence and duplicate
exclusion, and sends a termination signal. It does not run the repository's test suites.
