<p align="center"><img src="docs/images/banner.svg" width="100%" alt="Rusty Sync: Keep folders in sync across PCs, drives and NAS"></p>
<h1 align="center"><img src="docs/images/icon.svg" width="40" height="40" align="middle" alt=""> Rusty Sync</h1>
<p align="center">
  <a href="https://github.com/rusty-win-tools/Sync/actions/workflows/windows.yml"><img src="https://github.com/rusty-win-tools/Sync/actions/workflows/windows.yml/badge.svg?branch=main" alt="Windows CI and release"></a>
  <a href="https://github.com/rusty-win-tools/Sync/actions/workflows/security.yml"><img src="https://github.com/rusty-win-tools/Sync/actions/workflows/security.yml/badge.svg?branch=main" alt="Repository security"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue" alt="MIT license"></a>
</p>

Keep folders in sync across PCs, drives and NAS.

## Windows downloads

Choose the download that matches **Settings > System > About > System type**. No GitHub account is required.

| Your PC | Installer | Portable |
| --- | --- | --- |
| Intel or AMD (x64) | [Install x64](https://github.com/rusty-win-tools/Sync/releases/latest/download/Sync-windows-x64.msi) | [x64 ZIP](https://github.com/rusty-win-tools/Sync/releases/latest/download/Sync-windows-x64.zip) |
| Windows on Arm (ARM64) | [Install ARM64](https://github.com/rusty-win-tools/Sync/releases/latest/download/Sync-windows-arm64.msi) | [ARM64 ZIP](https://github.com/rusty-win-tools/Sync/releases/latest/download/Sync-windows-arm64.zip) |

- **Installer:** Close the app before updating. Run the MSI, then open **Rusty Sync** from Start. It installs for your account only. Uninstall in **Settings > Apps** without removing your data or portable copies.
- **Portable:** Extract the **entire ZIP** into a new folder and run `Sync.exe`. Keep `rusty-sync-engine.exe`, the runtime, resources and subfolders together.

Both formats contain the WinUI 3 app, its local Rust engine, .NET and the Windows App SDK.
`Sync.exe` alone is not a portable copy. To check the download in PowerShell, run
`Get-FileHash .\Sync-windows-x64.msi -Algorithm SHA256`, replacing the filename with your MSI or ZIP.
Compare the hash with the entry in [SHA256SUMS.txt](https://github.com/rusty-win-tools/Sync/releases/latest/download/SHA256SUMS.txt) from the same release.

## Using Sync

Sync compares **two existing folders** and copies changes only after you
approve a review. It can then keep checking them while the app is open.
It does **not** mirror deletions, install a service or change drive mappings.
For important files, keep a separate backup on another device.

### Set up a job

1. Choose **Jobs > New job** and give it a unique name. Browse for Left and
   Right, or enter absolute paths such as `C:\Work`, `E:\Work copy`,
   `Z:\Shared` or `\\computer\share\folder`. Connect the USB drive or sign
   into the SMB share in Windows first. No software is needed on the other
   PC or NAS. Both roots must exist; Sync never creates a missing root.
2. Choose **Left → right** for one-way copying. Use **Swap sides** to reverse
   it. Choose **Two-way** for new files and edits in either folder.
   Review the excludes and watch interval before saving.
3. **Save only** stores the job without scanning. **Save & review** saves
   and starts a comparison. Reopen a saved job on **Jobs** and choose
   **Review changes** whenever you want a fresh dry run.
4. You can save up to 64 jobs. Pause a watched job before editing or
   removing it. Renaming or changing the interval preserves its baseline.
   Changing folders, direction or excludes starts a fresh comparison.
   **Remove** asks for confirmation and drops only the job definition.

### Read and resolve the dry run

Review scans both trees and hashes the primary data stream of each included
file with SHA-256. It does not write to either tree. It finds edits even if
the size and modified time did not change. Contents, not whichever clock is
newer, determine the direction. Identical files and folders are counted in
the summary rather than repeated in the table.

- **Add → / ← Add:** a new file or folder, including an empty directory,
  will be created on the missing side. In one-way mode extra right-side
  entries are marked **Keep right** and stay there.
- **Update → / ← Update:** the receiving file still matches the last
  accepted common hash and only the sending file changed.
- **Conflict:** the same relative path differs on the first comparison,
  both copies changed, a one-way destination was edited, or a previously
  synced file disappeared from a side that would receive a copy.
  Nothing wins by timestamp. A file versus folder conflict blocks that
  subtree; rename or relocate one manually and scan again.
- Select a row to see both sizes, modification times and hash prefixes.
  Hover for the full hash. Use the copy-path buttons to inspect both files.
  For a conflict, choose **Use left** or **Use right** when available.
  One-way jobs never write left. The surviving copy of a missing file
  can be restored explicitly. **Skip** leaves a conflict unresolved.
- Use the filters or **Ctrl+F** to narrow paths. Filtering is visual only:
  Apply includes rows outside the filter. To omit an ordinary file addition
  or update, select **Skip this file for this run only**. Parent directories
  are still created. Use excludes for durable exceptions.

Choose **Apply once** and check the folder pair, directions and counts in
the confirmation. It skips unresolved and omitted files. Sync rescans before
applying a manual plan; a stale plan is refused. The accepted common hashes
become the baseline for the next comparison. Even with no changes, applying
records the initial baseline. Renames are treated as separate names rather
than destructive moves; reconcile any old names yourself.

### Continuous sync, pauses and disconnects

After resolving conflicts and including all planned copies, choose
**Apply + watch**. Confirmation authorizes both this run and future
non-conflicting additions and versioned updates. Each job polls after its
previous run finishes, every 10–86,400 seconds (60 by default). This is a
full read and comparison, not a real-time change feed. For large folders or
slow shares, pick a longer interval. Jobs run serially, including while the
window is minimized. Watched jobs cannot share or nest their roots.

**Pause** stops a job; **Pause all** stops the schedules. **Pause & review**
returns a watched pair to manual review. **Cancel** asks the current worker
to stop at the next safe point. A blocked Windows network request can delay
cancellation or closing. Closing Sync stops all watches. Jobs are **paused
on every launch**; review and confirm again to resume.

If a root is unavailable, changed identity, cannot be scanned or contains
an unsupported item, the run stops. A continuous conflict pauses that job
before copying. An empty or unavailable source is never an instruction to
delete anything. Check **Activity**, reconnect the original media or share,
close locked files and review again. A different drive mounted at the same
letter or a recreated root requires a fresh job and comparison.

### Verified copies, versions and recovery

Each file is streamed into an exclusively locked `.rusty-sync-stage-*.part`
file in the destination folder. Sync flushes it and rereads it for SHA-256
verification. The source must match the reviewed hash, and before replacing
a file Sync locks and rechecks the old destination. The old file moves to
`.rusty-sync-versions\<UTC timestamp>-job-<id>\<relative path>` in the
**receiving root** before the staged file is published. A late writer at
the final name is never overwritten. If publication fails, Sync attempts to
restore the old version without replacing a new arrival.

This is per-file protection, not a transaction over a whole job. Completed
copies remain after a cancellation or error. A crash or disconnect between
the two renames may leave the old file in versions and a staging file
beside the intended destination. Reconnect and inspect both locations before
retrying. **Jobs > Copy versions path** copies the path for either side;
paste it in Explorer. To restore, pause the job, copy a version to a safe
separate folder, inspect it, then place the chosen file back and review.
Versions are plain files on that same device, not an independent backup.
They are not automatically pruned; allow room for both the copy and history.

### Exclusions, inputs and limits

Use one case-insensitive glob per line, up to 8 KiB total. A plain pattern
matches a name at any depth, e.g. `*.tmp` or `cache`. A matching directory
skips its entire subtree. Use `work\private\**` for a relative subtree;
`*` stays within a component and `**` can cross directories. Both sides use
the same rules. Defaults exclude `Thumbs.db`, `desktop.ini`, `~$*`, `*.tmp`,
`$Recycle.Bin` and `System Volume Information`. Names beginning
`.rusty-sync-stage-` and directories named `.rusty-sync-versions` are reserved
and excluded everywhere. Other hidden and system items are included.

- Choose separate, non-nested roots outside Sync's data directory and not
  containing it. Use Unicode drive-letter or UNC paths with backslashes,
  not device paths, links, aliases of the same folder or `..` segments.
  Sync checks directory identities, resolved names and ancestors. It refuses
  reparse points (including junctions), EFS-encrypted or offline placeholders,
  and ambiguous case-only names. Exclude unsupported entries or move them
  outside the pair. Align the spelling on both sides before retrying.
- Requires Windows access to list, read and lock folders and files, stable
  volume and directory IDs, and support for no-replace handle renames on
  the receiving file system. Some SMB servers, cloud folders and external
  file systems may not expose these features. Hard-linked destination files
  cannot be replaced because a link could change their saved version.
- Each side is limited to 100,000 included entries and 96 levels. Use roots
  and traversed folders within 4,096 UTF-8 bytes and applicable Windows
  path limits. A baseline is capped at 64 MiB. Split oversized trees into
  separate jobs. Files are streamed, with no whole-file size cap beyond
  available space and file-system limits.
- Sync copies regular file contents and sets file modification times.
  It is not a clone of ACLs, alternate streams, attributes, link topology or
  all timestamps. Metadata-only edits do not trigger a copy. Avoid live
  databases, running virtual machines and other multi-file transactions.

### Drops, Hub handoff and local data

Drop **one or two existing folders**. One fills Left in a new setup;
two fill Left and Right in the received order. Check the order before
saving. A file or a larger batch is rejected. Drops and Workset replays
**only prepare a draft**; they do not save, compare, copy or start watching.

Hub startup format: `Sync.exe --handoff "C:\My Work" "E:\Work copy"`.
Use one quoted absolute drive-letter path per argument (up to 4,096 UTF-8
bytes each). Use Set up for UNC paths. Only one instance runs per user;
if already open, drop into its window.

`%LOCALAPPDATA%\Rusty\Sync.WinUI` holds plain-text `jobs.json`, per-job
`baseline-<id>.json` files (folder identities, paths and hashes), and
`activity.json` (last 300 events with job names, times, counts and error
details that can include paths), plus appearance, Worksets and a session
lock. Removing or reconfiguring a job leaves old baselines and versions
intact. Sync does not store SMB passwords or upload files to a service.
Shares use the current Windows session. **Ctrl+B** toggles the sidebar.

## App updates

**App updates > Check for updates** compares this copy with the latest stable release on GitHub.
Turn on **Check automatically** for daily checks while the app is open and an in-app notice for each new version.
Checks are optional and off by default. They request only this app's public release address, never upload
your files or install anything. Check preferences and results are saved locally.

## Worksets and offline guide

Open **Worksets** from the sidebar or press **Ctrl+Alt+J**. Search page names,
saved worksets and the built-in guide. Press Enter to open the first matching page.
Choose **Build**, add pages in the order you use them, rearrange the steps and
save a named workset. Reopen it under **Saved** and choose a step to go there.
Press **Ctrl+Alt+J** again to pick up at the next step. A step changes the view;
it never automatically runs a command. Up to 24 worksets are stored locally in
`worksets.txt` alongside appearance settings.

To reuse inputs, drop them into the app first. **Attach last drop** adds up to
64 local paths to a draft. Saving records the paths in plain text, not the files
or unsaved changes. Review the list and use **Open inputs in this view** to send
it through the normal drop handler. Existing format and item limits still apply.
Removing a workset never removes source files.

## WinUI 3 and local builds

The Windows downloads use WinUI 3 and a local Rust engine. Settings and
Worksets live in `%LOCALAPPDATA%\Rusty\Sync.WinUI`, separate from the classic app.

For a framework-dependent build, use the .NET 10 SDK, Windows App Runtime 2, stable Rust
for MSVC, Visual C++ tools and the Windows SDK:

```powershell
dotnet build .\winui\RustySync.csproj -c Release -r win-x64 -p:Platform=x64
cargo test --locked --release --manifest-path .\winui\engine\Cargo.toml
```

Open `Sync.exe` in the build output. Keep `rusty-sync-engine.exe` and
the other output files beside it. Press **Ctrl+Alt+J** for Worksets and help.

For a self-contained build, run `.\release.ps1` from the repository root.
It checks the Rust engine, publishes the WinUI project and verifies the ZIP
under `dist`. The root Cargo project also contains the classic interface.
GitHub Actions builds x64 and ARM64, checks the installers against the ZIPs,
and publishes both formats and checksums only for the PR merge at the tip of `main`.

## Build

Use stable Rust with the MSVC toolchain, Visual Studio C++ build tools and the Windows SDK. Run `cargo test --locked` and `cargo clippy --locked --all-targets -- -D warnings`.

For a native WinUI build, run `.\release.ps1 -Architecture x64` or `.\release.ps1 -Architecture arm64` with the corresponding Rust target and MSVC libraries installed. Run tests on the target architecture when cross-compiling.

### Build the Windows installer

From the repository root in PowerShell 7.3 or later, with the .NET 10 SDK:

```powershell
.\release.ps1 -Architecture x64
.\installer\build.ps1 -Architecture x64
```

Use `arm64` in both commands for Windows on Arm. The installer script restores WiX 5.0.2
in a temporary folder and checks every installed file against the ZIP before writing
the MSI to `dist`.
