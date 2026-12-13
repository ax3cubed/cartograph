//! HD-04: a data folder holding the golden indexes, for front-end work against a real server.
//!
//!     cargo run -p cartoline-fixtures --example fixture-home -- /tmp/cartoline-fixture
//!     cargo run -p cartoline-cli -- serve --fixture /tmp/cartoline-fixture
//!
//! (`CARTOLINE_HOME=/tmp/cartoline-fixture cargo run -p cartoline-cli -- serve` is the same.)
//! Workspaces `northwind` and `history`; existing indexes are replaced.

fn main() {
    let dir = std::env::args_os()
        .nth(1)
        .map(std::path::PathBuf::from)
        .expect("usage: fixture-home <dir>");
    for (name, repo) in [
        ("northwind", cartoline_fixtures::northwind()),
        ("history", cartoline_fixtures::history()),
    ] {
        let ws = dir.join("workspaces").join(name);
        std::fs::create_dir_all(&ws).unwrap();
        let built = tempfile::tempdir().unwrap();
        let ix = cartoline_fixtures::index(&repo, built.path());
        std::fs::copy(ix, ws.join("index.cartoline")).unwrap();
        println!("{}", ws.join("index.cartoline").display());
    }
}
