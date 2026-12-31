# FR Unisono

Cross-platform desktop workspace (**Windows** & **macOS**) built with **Rust** and **Tauri v2**, designed to connect seamlessly to **Nextcloud** with a modular, upgradable architecture and dual **MCP (Model Context Protocol)** support.

## Highlights

- **Zero-Setup Nextcloud Integration:** One-click Login Flow v2, OS keychain credential storage, WebDAV/OCS sync, and local caching.
- **File Workspace:** Browse, pin folders, edit Markdown (`.md`), and preview videos, images, vector files, PDFs, and SolidWorks files.
- **Native Nextcloud Talk:** Team group chat with zero-copy cloud file references and offline SQLite caching.
- **3D Printing Slicer (Prusa MK3S):** Arrange multiple STL/3MF parts on a 250×210×210 mm build plate, choose Material + Rigidity + Quality, and export `.gcode` via headless PrusaSlicer CLI.
- In **Settings > Modules**, show or hide Files, Docs, Finance, 3D Printing, Chat, Automations, and MCP / AI. This device remembers your choices. Hidden modules lose their navigation buttons and shortcuts. Settings stays available so you can sign in or choose **Show all**. Hiding a module preserves its data and leaves background services and write approvals in place.
- **Dual MCP Support:** Built-in local MCP Server (`127.0.0.1`, off by default) and MCP Client capabilities.

## Invoice inbox

Sign in to Nextcloud in the desktop app and open **Finance → Invoice inbox**. Use a trusted HTTPS webmail origin, for example `https://mail.example.org`, and the mailbox login. Check with your IT team whether the mailbox permits Exchange Web Services with NTLM. The connector is read-only and cannot display a browser sign-in or a second-factor challenge; the mailbox password is stored only in the OS credential store.

The first check covers read and unread Inbox messages; later checks run every five minutes while the app is running. Messages are pre-selected using German and English invoice wording in attachment names, subjects and message text, plus a content-based recall net that inspects PDF/XML attachments and financial clues even when no wording appears. Mail is never modified.

Each selected attachment is downloaded into a private local cache and inspected with Poppler `pdftotext` (pure-Rust PDF fallback), embedded ZUGFeRD XML, and UBL/CII e-invoice parsing. Extracted fields are checked locally for math consistency, duplicates, recipient, known supplier and IBAN changes. With an optional TypeSafe API key (entered in **Invoice inbox → Jev classification**, stored only in the OS credential store), Jev (`jev-latest`) provides a typed document classification; Finance code owns all thresholds and final decisions.

Verified invoices are added to the ledger automatically as **Pending** with an explainable check summary. Exceptions stay in the review queue, sorted by warning priority, with the email text, extracted fields, warning reasons, an inline PDF preview and an **Open original** action. Review labels are reversible and only adjust sender ranking; they never create ledger entries. Payment approval and payment execution are never automated. The review queue, cached originals and scan progress are local to this computer and Nextcloud account.

## Workspace Layout

```text
├── Cargo.toml                   # Rust workspace root
├── LICENSE                      # GNU AGPL-3.0
├── crates/
│   ├── fr-core/                 # Domain types, config, errors, EventBus, FrModule trait
│   ├── fr-storage/              # StorageBackend trait, CloudPath, LocalFsBackend
│   ├── fr-nextcloud/            # Nextcloud URL validation, Login Flow v2 & WebDAV client
│   ├── fr-preview/              # Client-side preview classification & extractors
│   ├── fr-mcp/                  # Dual MCP Server + MCP Client
│   ├── fr-workflows/            # Declarative automation workflow engine
│   ├── fr-talk/                 # Nextcloud Talk OCS chat client & SQLite cache
│   ├── fr-slicer/               # Headless PrusaSlicer CLI runner, MK3S presets & validation
│   └── modules/
│       ├── fr-mod-files/        # Files domain module
│       ├── fr-mod-talk/         # Nextcloud Talk domain module
│       ├── fr-mod-slicer/       # 3D Printing Slicer domain module
│       ├── fr-mod-finance/      # Finance ledger domain module
│       └── fr-mod-automation/   # Automation workflows domain module
└── apps/
    └── desktop/
        ├── src-tauri/           # Thin Tauri v2 shell + tauri-specta IPC bindings
        └── ui/                  # React + TypeScript + Vite + Tailwind CSS workspace shell
```

## Development

### Prerequisites
- Rust (stable) with `rustfmt` and `clippy`
- Node.js 22+ & npm
- Tauri v2 platform prerequisites (WebView2 on Windows, Xcode Command Line Tools on macOS)

### Run Desktop App in Dev Mode
```bash
cd apps/desktop/ui
npm install
npm run tauri -- dev
```

First launch defaults to `https://dock.foerderacer.de` (editable in Settings). Optionally override the build-time default Nextcloud server URL (see [.env.example](.env.example)):
```bash
FR_DEFAULT_NEXTCLOUD_URL=https://dock.foerderacer.de npm run tauri -- build
```

### Verification Commands
```bash
# Rust workspace
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

# Frontend UI
cd apps/desktop/ui
npm run typecheck
npm run lint
npm run build
```

## License

Licensed under the [GNU Affero General Public License v3.0 (AGPL-3.0)](LICENSE).
The 3D Slicer module invokes external, unmodified prebuilt [PrusaSlicer](https://github.com/prusa3d/PrusaSlicer) binaries as a separate child process (also AGPL-3.0).
