# Dependency licence review

Reviewed for this standalone client, 2026-11-06. No donor source was copied. No engine/backend crates are linked.

| Direct dependency | Resolved version checked | Declared licence | Purpose |
| --- | --- | --- | --- |
| tauri | 2.12.5 | Apache-2.0 OR MIT | Windows WebView2 host, hidden windows and tray |
| tauri-build | 2.7.4 | Apache-2.0 OR MIT | Required Windows resources and capability/context generation |
| reqwest | 0.12.28 | MIT OR Apache-2.0 | Bounded native HTTP client; default features/TLS disabled, no proxy or redirects |
| serde_json | 1.0.154 | MIT OR Apache-2.0 | API JSON without shared engine contracts |
| playwright-core (development only) | 1.65.0 | Apache-2.0 | Headless installed Chrome/Edge checks; no browser download |

The Windows-filtered `cargo metadata --format-version 1 --filter-platform x86_64-pc-windows-msvc` graph resolved 270 packages, including the local package. All declared a licence; none of their licence expressions contained GPL or AGPL. This metadata review is narrower than the lead's full cargo-deny gate and does not replace it. Cargo.lock remains ignored by repository policy, so future resolution needs a fresh review.

Primary licence sources: [Tauri repository](https://github.com/tauri-apps/tauri), [reqwest source](https://github.com/seanmonstar/reqwest), [serde_json source](https://github.com/serde-rs/json), [Playwright package](https://github.com/microsoft/playwright/blob/main/packages/playwright-core/package.json). The resolved crate manifests and installed Playwright package metadata were also checked locally.
