# Third-party licenses

The programs in this repository (`wsbridge`, `wsbridge-core`, `wsbridge-server`) are MIT-licensed, see `LICENSE`.
They link the Rust crates below (the runtime dependency tree of the Linux build; the Android and iOS builds
use the same crates plus platform-specific ones). Each crate is distributed under the license shown; the full
license texts and copyright notices are in the crate sources (crates.io) and have to accompany binary
distributions where the license requires it. Regenerate this list with:

    cargo tree -p wsbridge -e normal --prefix none --format "{p}|{l}" | sort -u   # and -p wsbridge-server

| Crate | Version | License |
|---|---|---|
| bytes | 1.12.2 | MIT |
| cfg-if | 1.0.5 | MIT OR Apache-2.0 |
| errno | 0.3.15 | MIT OR Apache-2.0 |
| getrandom | 0.2.17 | MIT OR Apache-2.0 |
| libc | 0.2.191 | MIT OR Apache-2.0 |
| mio | 1.2.6 | MIT |
| once_cell | 1.21.4 | MIT OR Apache-2.0 |
| pin-project-lite | 0.2.19 | Apache-2.0 OR MIT |
| proc-macro2 | 1.0.107 | MIT OR Apache-2.0 |
| quote | 1.0.47 | MIT OR Apache-2.0 |
| ring | 0.17.14 | Apache-2.0 AND ISC |
| rustls | 0.23.49 | Apache-2.0 OR ISC OR MIT |
| rustls-pemfile | 2.2.0 | Apache-2.0 OR ISC OR MIT |
| rustls-pki-types | 1.16.0 | MIT OR Apache-2.0 |
| rustls-webpki | 0.103.17 | ISC |
| sha1_smol | 1.0.1 | BSD-3-Clause |
| signal-hook-registry | 1.4.9 | MIT OR Apache-2.0 |
| socket2 | 0.5.10 | MIT OR Apache-2.0 |
| socket2 | 0.6.7 | MIT OR Apache-2.0 |
| subtle | 2.6.1 | BSD-3-Clause |
| syn | 3.0.10 | MIT OR Apache-2.0 |
| tokio | 1.54.2 | MIT |
| tokio-macros | 2.7.2 | MIT |
| tokio-rustls | 0.26.6 | MIT OR Apache-2.0 |
| unicode-ident | 1.0.27 | (MIT OR Apache-2.0) AND Unicode-3.0 |
| untrusted | 0.9.0 | ISC |
| webpki-roots | 1.0.12 | CDLA-Permissive-2.0 |
| zeroize | 1.9.2 | Apache-2.0 OR MIT |

## Summary by license expression

- MIT OR Apache-2.0: 13
- MIT: 4
- Apache-2.0 OR MIT: 2
- Apache-2.0 OR ISC OR MIT: 2
- ISC: 2
- BSD-3-Clause: 2
- Apache-2.0 AND ISC: 1
- (MIT OR Apache-2.0) AND Unicode-3.0: 1
- CDLA-Permissive-2.0: 1
