# WinSuite Four-Pillar Monorepo

This repository is the unified **WinSuite** four-pillar monorepo combining the custom WinRust base shell with the three companion pillars under `pillars/`.

## Repository Layout & Ownership

| Pillar | Path | Ownership / Source of Truth | Upstream | License |
| --- | --- | --- | --- | --- |
| **WinRust** (Base) | Repository root (`/`) | Custom fork of upstream WinRust | `https://github.com/HuhDept/WinRust.git` | `MIT OR Apache-2.0` |
| **Argus** | `pillars/argus` | Upstream snapshot (`scripts/sync-pillars-upstream.ps1`) | `https://github.com/Ray-lea/Argus.git` | **`AGPL-3.0-only`** |
| **Rustyfiles** | `pillars/rustyfiles` | Upstream snapshot (`scripts/sync-pillars-upstream.ps1`) | `https://github.com/gelenmedya/rustyfiles.git` | `MIT` |
| **DeskPilot** | `pillars/deskpilot` | **First-party (source of truth in this monorepo)** | Archived legacy repo (`DeskPilot.git`, cut over at `f161047`) | `MIT OR Apache-2.0` |

## Licensing Boundaries

Each pillar retains its own license and builds as an independent process/binary:

- **WinRust** (root) and **DeskPilot** (`pillars/deskpilot`): `MIT OR Apache-2.0` (`LICENSE-MIT`, `LICENSE-APACHE`).
- **Rustyfiles** (`pillars/rustyfiles`): `MIT`.
- **Argus** (`pillars/argus`): **`AGPL-3.0-only`**. Argus is kept strictly isolated under `pillars/argus` and distributed as a standalone installer/process (invoked via OS process launch / `taskmgr.exe` IFEO, never statically or dynamically linked into WinRust, Rustyfiles, or DeskPilot). Any modifications distributed for Argus must remain compliant with `AGPL-3.0-only`.

## Upstream Sync Workflow

- Sync third-party upstream pillars (`argus`, `rustyfiles`) without overwriting first-party `pillars/deskpilot`:
  ```powershell
  .\scripts\sync-pillars-upstream.ps1
  ```
- Sync metadata is tracked in [`pillars/UPSTREAM_SYNC.json`](pillars/UPSTREAM_SYNC.json).
- `pillars/*` crates are excluded from the root Cargo workspace (`Cargo.toml` `exclude`) so root `cargo metadata` and WinRust builds remain independent.
