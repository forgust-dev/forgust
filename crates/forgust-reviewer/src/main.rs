//! `forgust-review`: run in an AI review job of Forgust (see the README for
//! the variables it reads and the report it writes).

#![forbid(unsafe_code)]

fn main() {
    if std::env::args().nth(1).as_deref() == Some("--version") {
        println!("forgust-review {}", env!("CARGO_PKG_VERSION"));
        return;
    }
    std::process::exit(forgust_reviewer::run_from_env());
}
