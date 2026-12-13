//! `cargo run -p cartoline-eval` prints the precision table; `--write` also rewrites
//! `docs/precision.md` and `docs/precision.json`.

fn main() {
    let r = cartoline_eval::evaluate_set_a();
    print!("{}", cartoline_eval::render(&r));
    if std::env::args().any(|a| a == "--write") {
        cartoline_eval::write_docs(&r).expect("write docs");
    }
}
