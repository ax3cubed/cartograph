//! The adapters of the symbols pass (XS-25): defs and refs for TypeScript and JavaScript, Go and
//! Python.

use super::Embedded;

pub(super) static SYMBOLS: &[Embedded] = &[
    (
        include_str!("../../adapters/symbols/adapter.toml"),
        &[
            (
                "defs.scm",
                include_str!("../../adapters/symbols/queries/defs.scm"),
            ),
            (
                "refs.scm",
                include_str!("../../adapters/symbols/queries/refs.scm"),
            ),
            (
                "imports.scm",
                include_str!("../../adapters/symbols/queries/imports.scm"),
            ),
        ],
    ),
    (
        include_str!("../../adapters/symbols-ts/adapter.toml"),
        &[
            (
                "defs.scm",
                include_str!("../../adapters/symbols-ts/queries/defs.scm"),
            ),
            (
                "refs.scm",
                include_str!("../../adapters/symbols-ts/queries/refs.scm"),
            ),
        ],
    ),
    (
        include_str!("../../adapters/symbols-go/adapter.toml"),
        &[
            (
                "defs.scm",
                include_str!("../../adapters/symbols-go/queries/defs.scm"),
            ),
            (
                "refs.scm",
                include_str!("../../adapters/symbols-go/queries/refs.scm"),
            ),
        ],
    ),
    (
        include_str!("../../adapters/symbols-py/adapter.toml"),
        &[
            (
                "defs.scm",
                include_str!("../../adapters/symbols-py/queries/defs.scm"),
            ),
            (
                "refs.scm",
                include_str!("../../adapters/symbols-py/queries/refs.scm"),
            ),
        ],
    ),
];
