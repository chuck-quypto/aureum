# Windows and macOS first, Linux second, Android later

Partly superseded by [ADR 0004](0004-simplify-for-single-user-analysis.md) (29 October 2026).

Accepted 24 October 2026. The first release wave requires native Windows and macOS acceptance; Linux is the subsequent required desktop wave. Preserve Android portability through a platform-independent Rust domain, a versioned vault/import format, a thin shell, and explicit adapters for lifecycle, paths, native dialogs, and source transport.

Tauri's mobile support makes a later Android evaluation reasonable, but desktop success does not qualify Android storage, SQLCipher linkage, background/lock behavior, source authentication, or touch UI. Native OS evidence is not interchangeable. No cloud synchronization or desktop-to-mobile secret copying is implied by the future port.
