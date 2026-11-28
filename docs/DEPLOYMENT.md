# CrossRate deployment and release runbook

Credentials never belong in Git. The default deployment needs **no Apple or
Firebase account**: the service monitors markets and delivers alerts through the
free ntfy app. Native APNs/FCM are optional additions.

## Verified toolchain

| Tool | Version |
|---|---|
| Rust / Cargo | 1.97.1 |
| Node / pnpm | 25.9.0 / 11.12.0 |
| Tauri CLI | 2.12.6 |
| Tauri crate | 2.12.7 |
| Xcode | 27.2 (27B52) |
| CocoaPods | 1.16.2 |
| JDK | Temurin 21.0.11 |
| Android SDK / NDK | compileSdk 37, minSdk 29, NDK 27.1.12297006 |
| Docker | 29.8.2 |
| SQLite driver | sqlx 0.8.6 |

## 1. Build and test

```bash
pnpm install
pnpm build
cargo test --workspace
cargo run -p crossrate-server -- check AED MAD   # live Binance/FX probe
```

Build the service image locally (or let Dokploy build it):

```bash
docker build -t crossrate-server:0.1.2 .
docker run --rm -p 18080:8080 -v crossrate-data:/data crossrate-server:0.1.2
curl -s http://127.0.0.1:18080/healthz
```

## 2. Deploy on Dokploy

1. Create a **Docker Compose** application from `docker-compose.dokploy.yml`.
2. Set `CROSSRATE_IMAGE` to a built/pushed image tag, or let Dokploy build the
   compose `build:` context.
3. Add the HTTPS domain and point it at container port **8080**.
4. Keep **one replica**. Compose's `deploy.update_config` is Swarm-only, so set
   Dokploy's update strategy to stop-before-start; never run two schedulers over
   the same SQLite volume.
5. Mount `crossrate-data` at `/data` (database `/data/crossrate.db`, WAL).
6. Default delivery is ntfy:
   - `CROSSRATE_NTFY_URL=https://ntfy.sh` (or self-hosted)
   - optional `CROSSRATE_NTFY_TOKEN` for a protected server/topic.
   `ntfy.sh` sees alert title/body; use self-hosted ntfy for privacy.
7. `CROSSRATE_LOG_FORMAT=json` gives structured logs. Health:
   `GET https://<domain>/healthz` (no private data).

First deployment check from the VPS (confirms real Binance P2P + FX):

```bash
docker compose exec crossrate \
  crossrate-server --db /data/crossrate.db check AED MAD
```

A 451/regional block must be reported; do not add bypass infrastructure.

### Optional native APNs/FCM

Only needed if a paid Apple Developer account / Firebase project exists.

- APNs: mount the `.p8` at a path inside the container, then set
  `CROSSRATE_APNS_KEY_PATH` to that **same path**, plus
  `CROSSRATE_APNS_KEY_ID`, `CROSSRATE_APNS_TEAM_ID`, and topic.
- FCM: mount the service-account JSON and set
  `CROSSRATE_FCM_SERVICE_ACCOUNT_PATH` to its **same path**.
- Partial/invalid configuration is ignored; other providers keep working.
- Android also needs `google-services.json` at
  `src-tauri/gen/android/app/google-services.json` at build time.
- iOS needs a push-capable provisioning profile with `aps-environment`; a free
  personal profile does **not** include Push Notifications.

## 3. Device lifecycle

Run commands inside the running container (or locally against a test DB):

```bash
docker compose exec crossrate crossrate-server --db /data/crossrate.db device create --label "Karim iPhone"
docker compose exec crossrate crossrate-server --db /data/crossrate.db device list
docker compose exec crossrate crossrate-server --db /data/crossrate.db device rotate dev_xxx
docker compose exec crossrate crossrate-server --db /data/crossrate.db device revoke dev_xxx
```

The plaintext `cr_…` token is printed once; only its SHA-256 hash is stored.
Rotating invalidates the old token. Revoking stops monitoring and fails queued
events. After creating a device, restart the service or `POST /v1/refresh` from
the app so its monitor starts.

## 4. Install the apps

### Android

```bash
adb install -r artifacts/mobile/CrossRate-0.1.2-android-arm64.apk
```

Release signing material lives outside Git:
`~/.crossrate/release/crossrate-release.jks` and `credentials.properties`
(mode 600), referenced by the gitignored
`src-tauri/gen/android/keystore.properties`. Losing this keystore means a new
signing identity; existing installs must be uninstalled before installing a
build signed with a different key.

Rebuild with:

```bash
./scripts/build-android-release.sh
```

### iOS

A signed IPA requires an Apple signing identity and a provisioning profile with
the target iPhone UDID; this is device distribution, not App Store submission.
Set `APPLE_DEVELOPMENT_TEAM` (currently `7869M78A5Z` on this Mac) and run:

```bash
./scripts/build-ios-release.sh
```

If the available profile is a personal/free profile, it expires in 7 days and
does not support Push Notifications. This iPhone is installed with the final IPA
and shows live data; the current profile expires 2026-12-04. A Personal Team also
allows only **3 apps per device** — if the install reports
“maximum number of installed apps using a free developer profile”, remove one
sideloaded app and retry:

```bash
xcrun devicectl device install app --device 00008130-0001056C1061401C \
  <path>/Payload/CrossRate.app
```

```bash
pnpm tauri ios build --debug --target aarch64-sim
xcrun simctl install booted src-tauri/gen/apple/build/arm64-sim/CrossRate.app
```

### First run

Enter the HTTPS server URL and the `cr_…` device token. Credentials are stored
in iOS Keychain / Android Keystore-backed storage. The dashboard refreshes every
5 seconds while visible and shows an offline banner with the last snapshot time.

## 5. Free push with ntfy

1. In the app: Settings → Alerts → Server → **Use ntfy**.
2. The app creates an unguessable `cr-…` topic and registers it with the server.
3. Install the ntfy app (App Store / Play Store) and subscribe to that topic.
4. Tap an alert: its click target is `crossrate://dashboard`, which opens
   CrossRate. Delivery still depends on the ntfy app and OS notification settings.

To rotate a leaked topic: tap **Refresh topic** (generates a new topic and
re-registers it), then subscribe the ntfy app to the new value. This is not a
guaranteed exactly-once channel and the ntfy provider can delay or drop messages.

## 6. Optional APNs/FCM verification

```bash
curl -X POST -H "Authorization: Bearer cr_…" https://<domain>/v1/test-alert
```

`POST /v1/test-alert` is rate-limited to one per 30 s per device. A provider
acceptance (HTTP 200 from APNs/FCM) is not proof of device delivery; check
`/healthz` `pushConfigured`, then observe the locked phone. Notification timing
and delivery depend on the OS/network; no exactly-once guarantee.

## 7. Backup and restore

Online backup using SQLite's backup API inside the container:

```bash
docker compose exec crossrate sh -c \
  "sqlite3 /data/crossrate.db \".backup '/data/backup-$(date +%F).db'\""
docker compose cp crossrate:/data/backup-2026-11-27.db ./crossrate-backup.db
```

Restore:

```bash
docker compose stop crossrate
docker compose cp ./crossrate-backup.db crossrate:/data/crossrate.db
docker compose exec crossrate sh -c 'rm -f /data/crossrate.db-wal /data/crossrate.db-shm'
docker compose start crossrate
curl -fsS https://<domain>/healthz
```

Monitors resume from persisted crossing state; an already-notified crossing is
not re-announced.

## 8. Artifacts and verification

```bash
./scripts/verify-artifacts.sh artifacts/mobile/CrossRate-0.1.2-android-arm64.apk
(cd artifacts/mobile && shasum -a 256 -c SHA256SUMS)
"$ANDROID_HOME/build-tools/37.0.0/apksigner" verify --print-certs \
  artifacts/mobile/CrossRate-0.1.2-android-arm64.apk
```

Artifacts are distributed out-of-band; APK/IPA binaries are gitignored while
`SHA256SUMS` and `BUILD-REPORT.md` are tracked. Never call an unsigned archive or
debug APK a release.

## 9. Rollback and recovery

1. Redeploy the previous image tag with the same `/data` volume.
2. Do not roll back across an incompatible schema migration; migrations are
   forward-only.
3. Verify `/healthz` and one device snapshot.
4. Lost phone: `device revoke`. Lost server DB: restore `/data` or recreate
   devices and reconnect each phone.
5. Lost Android keystore: create a new key, uninstall/reinstall the app on every
   phone. Lost iOS profile: re-provision and reinstall before expiry.

## 10. Remaining external prerequisites

- Paid APNs capability/key and a push-capable profile are still required for
  direct iOS push. The free/ntfy path needs neither.
- A Firebase project + `google-services.json` + service account are required for
  direct Android push. ntfy needs neither.
- A physical iPhone installed the final IPA and showed live data; no locked-screen
  ntfy notification has been observed yet. A physical Android is still needed for
  equivalent verification.
- Dokploy access/domain is required to verify the VPS provider check.
