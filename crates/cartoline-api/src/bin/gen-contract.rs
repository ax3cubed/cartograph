//! Writes the OpenAPI file and the JSON Schema the TypeScript types are generated from.
//! Run from the repository root: `cargo run -p cartoline-api --bin gen-contract`, then `pnpm gen:types`.

use std::path::Path;

fn main() -> std::io::Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    std::fs::write(
        root.join(cartoline_api::OPENAPI_PATH),
        cartoline_api::render(&cartoline_api::openapi()),
    )?;
    std::fs::write(
        root.join(cartoline_api::SCHEMA_PATH),
        cartoline_api::render(&cartoline_api::json_schema()),
    )?;
    println!(
        "wrote {} and {}",
        cartoline_api::OPENAPI_PATH,
        cartoline_api::SCHEMA_PATH
    );
    Ok(())
}
