# Contributing to ClipCatcher

## Windows setup

Use Windows x64 with PowerShell 7, Git, Node.js 24 or 26, npm, stable Rust with the MSVC toolchain, Visual Studio Build Tools with Desktop development with C++, a Windows SDK, and WebView2. Use Microsoft Edge for browser tests.

Install the x64 OpenSSL development libraries. [The Cargo configuration](.cargo/config.toml) expects the include directory and `lib\VC\x64\MD` under `C:\Program Files\OpenSSL-Win64`. Override `OPENSSL_INCLUDE_DIR` and `OPENSSL_LIB_DIR` for a different development layout. The Windows installer build also needs static libraries at the paths in [cargo-static.ps1](scripts/cargo-static.ps1).

From the repository root, install the locked dependencies and start the app.

```powershell
npm ci
npm run tauri -w apps/desktop -- dev
```

For a frontend-only preview, run `npm run dev:mock -w apps/desktop` instead. It uses sample data. Both modes use port 1420. Use a disposable vault for development.

## Browser integration

Build the extension and native host, then register the host for the current Windows user.

```powershell
npm run build -w apps/extension
cargo build --locked --release --manifest-path crates/native-host/Cargo.toml
pwsh -NoProfile -File scripts/register-host.ps1 -Browser Both
```

Registration changes the per-user native messaging settings for Chrome and Edge and can replace an existing registration. Use a test account if you have the installed app. Open the browser’s extensions page, enable developer mode and load `apps/extension` unpacked. With the desktop app running, save a public test article to the disposable vault and verify the text and source.

## Checks

Run the checks related to your change. The contract validator compiles Rust fixtures and can take several minutes on a clean machine.

```powershell
cargo check --workspace --locked
cargo test --workspace --locked
npm run contracts:validate
npm run build -w apps/desktop
npm test -w apps/desktop
npm run build -w apps/extension
npm test -w apps/extension
npm run build -w packages/plugin-sdk
npm test -w packages/plugin-sdk
```

For the browser walkthrough, stop any running development server on port 1420 and run `npm run e2e`. The tests use a simulated backend. See [the plugin example](plugins/clip-to-pdf/README.md) for rebuilding the bundled WebAssembly module after changing plugin code.

## Packaging

Run `npm run tauri -w apps/desktop -- build` for a local Windows installer and `npm run package -w apps/extension` for the extension package. A local build does not sign or publish a release. Never commit signing material or real vaults.

## Pull requests

Keep the change focused, explain what a user can do after it lands and include the checks you ran. Use invented data in fixtures, screenshots and issue reports. For permission changes, include a test for a denied action as well as an allowed one.

The public site is served directly from `docs/` on the main branch. Keep assets relative and preserve the privacy page and the Windows section. Only place public material in that directory.

## Continuous integration

The [Build workflow](https://github.com/samykabu/clipcatcher/actions/workflows/build.yml) runs on GitHub-hosted Windows x64 machines for pull requests to main, pushes to main and manual runs. Three required checks cover the desktop frontend and unit tests, browser packages and SDK, Rust and contract tests, and the Windows installer. For the plugin scaffold test, run `rustup target add wasm32-unknown-unknown` before testing locally.

Use a passing main run to download the **ClipCatcher-extensions** and **ClipCatcher-Windows-x64-unsigned** artifacts. GitHub retains these for 14 days. Treat them as test builds. Release signing and browser store submission are separate.

### Windows release

After Foundation approval, connect [SignPath to GitHub Actions](https://docs.signpath.io/trusted-build-systems/github) for this repository. Restrict the signing policy to the protected main branch, require manual approval and configure the default ZIP artifact to sign the single ClipCatcher NSIS installer. Set Actions variables `SIGNPATH_ORGANIZATION_ID`, `SIGNPATH_PROJECT_SLUG` and `SIGNPATH_SIGNING_POLICY_SLUG` from SignPath. Store a submitter-only token as the Actions secret `SIGNPATH_API_TOKEN`.

Run `gh workflow run build.yml --ref main -f windows_draft=true`. After all checks pass, approve the matching request in SignPath within one hour. The release job verifies the installer version, Windows trust, publisher and timestamp, then creates a draft with the signed installer and its SHA-256 checksum. Review the draft before publishing. Use a new desktop version for each release.

Submit changes through a pull request against main. Resolve review threads and bring the branch up to date before merging.
