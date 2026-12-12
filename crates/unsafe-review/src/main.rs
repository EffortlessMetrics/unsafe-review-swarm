#![forbid(unsafe_code)]

use std::io::{self, Write};

fn main() {
    match unsafe_review_cli::run(std::env::args()) {
        Ok(()) => {}
        Err(unsafe_review_cli::RunFailure::PolicyViolation(msg)) => {
            let _ = writeln!(io::stderr(), "unsafe-review: policy: {msg}");
            std::process::exit(1);
        }
        Err(unsafe_review_cli::RunFailure::Tool(msg)) => {
            let _ = writeln!(io::stderr(), "unsafe-review: {msg}");
            std::process::exit(2);
        }
    }
}
