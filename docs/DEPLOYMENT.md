# CrossRate deployment and release runbook

This document records the exact operational steps for the service, signing,
rotation, backup and rollback. Credentials never belong in Git.

## Verified toolchain

| Tool | Version on the build Mac |
|---|---|
| Rust / Cargo | 1.97.1 |
| Node / pnpm | 25.9.0 / 11.12.0 |
| Tauri CLI | 2.12.6 |
| Tauri crate | 2.12.7 |
| Xcode | 27.2 (27B52) |
| CocoaPods | 1.16.2 |
| XcodeGen | installed by `tauri ios init` |
| JDK | Temurin 21.0.11 |
| Android SDK / build tools | compileSdk 37, minSdk 29 |
| Android NDK | 27.1.12297006 |
| Docker | 29.8.2 |
| SQLite driver | sqlx 0.8.6 |

## 1. Build and test locally

```bash
pnpm install
pnpm build
CARGO_HOME="$PWD/.cargo-home" cargo test --workspace
cargo run -p crossrate-server -- check AED MAD   # live provider probe
```

On Linux, the equivalent core/service checks run in the Docker build:

```bash
docker build -t crossrate-server:local .
```

## 2. Deploy the monitor on Dokploy

1. Push this repository to the Git provider connected to Dokploy.
2. Create a **Docker Compose** application using `docker-compose.dokploy.yml`.
3. Set the image tag (`CROSSRATE_IMAGE`) for the release you intend to run.
4. Add the domain in Dokploy and point it at container port **8080**. Dokploy
   terminates HTTPS; the container only listens on the internal network.
5. Keep **one replica**. The compose file sets `order: stop-first`; do not enable
   rolling updates or a second scheduler, because one process owns SQLite and
   the monitor tasks.
6. Mount the named volume `crossrate-data` at `/data`. The database path is
   `/data/crossrate.db` (WAL enabled).
7. Provide secrets as protected files:
   - `/run/secrets/apns_key.p8`
   - `/run/secrets/fcm_service_account.json`
   - `CROSSRATE_APNS_KEY_ID`, `CROSSRATE_APNS_TEAM_ID`, optional topic.
   Empty files disable the corresponding provider; `/healthz` reports
   `pushConfigured: false` and monitors continue to run.
8. `CROSSRATE_LOG_FORMAT=json` gives structured logs. Health:
   `GET https://<domain>/healthz` returns status, database, device/monitor counts
   and uptime but no private data.

First deployment check (required): from the VPS container, confirm real Binance
P2P and FX retrieval:

```bash
docker compose exec crossrate crossrate-server check AED MAD
```

A 451/regional block must be reported; do not add proxy/bypass infrastructure.

## 3. Device lifecycle

All commands run **inside the deployment host** (or locally for a test DB):

```bash
crossrate-server --db /data/crossrate.db device create --label "Karim iPhone"
crossrate-server --db /data/crossrate.db device list
crossrate-server --db /data/crossrate.db device rotate dev_xxx
crossrate-server --db /data/crossrate.db device revoke dev_xxx
```

- The plaintext `cr_…` token is printed **once**; only its SHA-256 hash is stored.
- Rotating invalidates the previous token immediately. Revoking stops the monitor
  and fails queued push events.
- Each device has independent pair, threshold, filters, revision, snapshot and
  crossing state. There is no public signup or remote admin route.

## 4. Push provider setup

### APNs

1. Create an APNs **.p8** key in Apple Developer, note Key ID and Team ID.
2. Put the key on the server as a protected file; set
   `CROSSRATE_APNS_KEY_ID`, `CROSSRATE_APNS_TEAM_ID`, and
   `CROSSRATE_APNS_TOPIC=com.crossrate.mobile`.
3. In `src-tauri/gen/apple/crossrate_iOS/crossrate_iOS.entitlements`, the signed
   build must carry `aps-environment` (`development` for development /
   release-testing profiles, `production` for distribution). Xcode provisioning
   can override this value; verify the exported entitlements before shipping.
4. The app reports the entitlement/profile environment to `PUT /v1/push-token`.

### FCM

1. Create a Firebase project and Android app `com.crossrate.mobile`.
2. Place `google-services.json` at
   `src-tauri/gen/android/app/google-services.json` **only on the build machine**
   (gitignored). The Gradle build applies the Google Services plugin only when
   this file exists.
3. Create a service account with Firebase Cloud Messaging permissions and put
   its JSON on the server; set `CROSSRATE_FCM_SERVICE_ACCOUNT_PATH`.
4. Rebuild and reinstall Android after adding `google-services.json`.

Without these files the apps still build and the service still monitors; push
registration reports a configuration error instead of crashing.

## 5. Mobile builds

```bash
# Development
pnpm ios:dev
pnpm android:dev

# Android release APK (signed with the persistent release key)
pnpm android:build

# iOS device archive / IPA export (requires Apple membership + provisioning)
pnpm ios:build
```

Android signing:

- Keystore: `~/.crossrate/release/crossrate-release.jks` (outside Git)
- Passwords: `~/.crossrate/release/credentials.properties` (mode 600)
- `src-tauri/gen/android/keystore.properties` (gitignored) points Gradle at them.
- Loss of this keystore means a new signing identity; existing installs cannot be
  updated in place. Back it up in a password manager.

iOS signing:

- Set `bundle.iOS.developmentTeam` or `APPLE_DEVELOPMENT_TEAM`.
- Install the Apple Development certificate and a provisioning profile that
  includes the registered devices and Push Notifications capability.
- Export with `--export-method release-testing`.
- Verify `codesign -d --entitlements` and the embedded profile before delivery.

## 6. Artifacts and integrity

Release artifacts are assembled under `artifacts/mobile/`:

```text
CrossRate-<version>-android-arm64.apk
CrossRate-<version>-ios.ipa          (only when signed)
SHA256SUMS
BUILD-REPORT.md
```

Verify Android:

```bash
apksigner verify --print-certs artifacts/mobile/CrossRate-0.1.2-android-arm64.apk
sha256sum -c artifacts/mobile/SHA256SUMS
```

Never label an unsigned archive or debug APK as a release.

## 7. Backup and restore

```bash
# Online backup (safe with WAL), run on the host:
docker compose exec crossrate \
  sqlite3 /data/crossrate.db ".backup '/data/backup-$(date +%F).db'"
docker compose cp crossrate:/data/backup-YYYY-MM-DD.db ./crossrate-backup.db
```

Restore:

1. Stop the service (single replica; `docker compose stop crossrate`).
2. Keep a copy of the current `/data/crossrate.db`, `-wal`, `-shm`.
3. Replace `/data/crossrate.db` with the backup and remove stale `-wal`/`-shm`.
4. Start the service and check `/healthz` plus one device snapshot.
5. Monitors resume from persisted crossing state; an already-notified crossing
   is not re-announced.

## 8. Rollback

1. Redeploy the previous image tag in Dokploy with the same `/data` volume.
2. Do not roll back across a schema migration unless the older image is known to
   tolerate the newer schema; migrations are forward-only.
3. Verify `/healthz`, then a snapshot for each device.

## 9. Credential rotation and recovery

| Credential | Rotation | Recovery |
|---|---|---|
| Device token | `device rotate <id>` then reconnect the phone | Lost phone: `device revoke <id>` |
| APNs .p8 | Create new key, update mounted file, restart | Old key remains valid at Apple until revoked |
| FCM service account | Create new key JSON, replace mounted file, restart | Delete old key in Google Cloud |
| Android release keystore | New keystore means a new signing identity | Restore from the offline backup; otherwise uninstall/reinstall |
| Server bearer DB | Restore `/data` backup | Devices must be re-created if the DB is lost |

## 10. Known blockers in this checkout

- No Apple Developer membership/Team ID/provisioning/APNs key was available, so
  no signed IPA or physical iOS push was produced.
- No Dokploy access/hostname was available, so the VPS regional provider check
  is still outstanding.
- No physical iPhone/Android was available; Android acceptance used an arm64
  emulator and iOS used an unsigned device archive.
- No Firebase project/google-services.json or FCM service account was available;
  the Android push code builds but cannot obtain an FCM token yet.
